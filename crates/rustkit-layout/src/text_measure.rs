use crate::pass_memo;
use crate::text::{self, FontFamilyChain, GlyphRun, RunGlyph, ShapedRun, TextMetrics, TextShaper};
use crate::text_memo;
use crate::TextLine;
use rustkit_css::Length;

/// Per-character pair kerning for `text` in `font_family` (a CSS family list), as page text
/// is kerned (`TextShaper::pair_kerning`); zeros where it is not measured (not macOS). Text
/// controls add it to their per-character advances (INPUT-PAIR-KERNING).
pub fn text_pair_kerning(text: &str, font_family: &str, font_size: f32, font_weight: u16) -> Vec<f32> {
    #[cfg(target_os = "macos")]
    {
        TextShaper::new().pair_kerning(
            text,
            &FontFamilyChain::from_css_value(font_family),
            rustkit_css::FontWeight(font_weight),
            font_size,
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (font_family, font_size, font_weight);
        vec![0.0; text.chars().count()]
    }
}

/// Measure text using the text shaper.
///
/// This provides accurate text measurement using DirectWrite on Windows.
pub fn measure_text_advanced(
    text: &str,
    font_family: &str,
    font_size: f32,
    font_weight: rustkit_css::FontWeight,
    font_style: rustkit_css::FontStyle,
) -> TextMetrics {
    measure_text_with_spacing(
        text,
        font_family,
        font_size,
        font_weight,
        font_style,
        0.0,
        0.0,
    )
}

/// Entries the per-thread text-measurement memo of
/// [`measure_text_with_spacing`] holds in its clock, plus `cap / 16` recently
/// turned-away ones; past it, entries are evicted one at a time
/// (`text_memo`), never all at once. An entry is about 200 bytes (a 64-byte
/// key in an `Rc`, 40 bytes of metrics, map and ring slots, the text and
/// family name on the heap): about 3.5 MB per thread when full of short
/// strings.
pub(crate) const TEXT_MEASURE_MEMO_CAP: usize = 16384;

/// The text-measure memo's key (TEXT-MEMO-KEY): the text, the family name
/// and the numbers that select a measurement. Owned only when stored; a
/// lookup borrows the strings ([`MeasureKeyLike`]).
#[derive(PartialEq, Eq)]
struct MeasureKey {
    text: String,
    family: String,
    nums: MeasureNums,
}

/// Size, weight, style, letter and word spacing, as bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MeasureNums(u32, u16, u8, u32, u32);

/// One view of a measure key, owned or borrowed: both hash and compare
/// through `parts`, so a borrowed probe finds the owned entry.
trait MeasureKeyLike {
    fn parts(&self) -> (&str, &str, MeasureNums);
}

impl MeasureKeyLike for MeasureKey {
    fn parts(&self) -> (&str, &str, MeasureNums) {
        (&self.text, &self.family, self.nums)
    }
}

impl MeasureKeyLike for (&str, &str, MeasureNums) {
    fn parts(&self) -> (&str, &str, MeasureNums) {
        *self
    }
}

impl std::hash::Hash for MeasureKey {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.parts().hash(h)
    }
}

impl std::hash::Hash for dyn MeasureKeyLike + '_ {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.parts().hash(h)
    }
}

impl PartialEq for dyn MeasureKeyLike + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn MeasureKeyLike + '_ {}

impl<'a> std::borrow::Borrow<dyn MeasureKeyLike + 'a> for std::rc::Rc<MeasureKey> {
    fn borrow(&self) -> &(dyn MeasureKeyLike + 'a) {
        &**self
    }
}

/// Measure text using the text shaper with letter-spacing and word-spacing.
///
/// This provides accurate text measurement using DirectWrite on Windows,
/// with support for CSS letter-spacing and word-spacing properties.
///
/// Results are memoised per thread. Intrinsic sizing (flex and grid
/// min/max-content, shrink-to-fit) walks the same subtree once per ancestor
/// that asks, so a deep flex page measures each word dozens of times:
/// netflix spent 17 s of its first layout in Core Text shaping, reached
/// from `own_min_content_width` / `own_max_content_width` again and again.
/// The answer depends only on the arguments and on the installed
/// `@font-face` set, so entries are dropped whenever that set changes.
pub fn measure_text_with_spacing(
    text: &str,
    font_family: &str,
    font_size: f32,
    font_weight: rustkit_css::FontWeight,
    font_style: rustkit_css::FontStyle,
    letter_spacing: f32,
    word_spacing: f32,
) -> TextMetrics {
    use std::cell::RefCell;

    thread_local! {
        static MEMO: RefCell<text_memo::TextMemo<MeasureKey, TextMetrics>> =
            RefCell::new(text_memo::TextMemo::new(TEXT_MEASURE_MEMO_CAP));
    }

    let generation = rustkit_text::webfonts::generation();
    let nums = MeasureNums(
        font_size.to_bits(),
        font_weight.0,
        font_style as u8,
        letter_spacing.to_bits(),
        word_spacing.to_bits(),
    );
    // Looked up by the borrowed text and family name: only a miss builds the
    // owned key it stores (TEXT-MEMO-KEY).
    let probe = (text, font_family, nums);
    let cached = MEMO.with(|m| {
        let mut m = m.borrow_mut();
        m.sync_generation(generation);
        m.get_by(&probe as &dyn MeasureKeyLike)
    });
    if let Some(metrics) = cached {
        return metrics;
    }
    #[cfg(test)]
    TEXT_MEASURE_KEYS.with(|n| n.set(n.get() + 1));
    let key = MeasureKey { text: text.to_string(), family: font_family.to_string(), nums };
    let metrics = shape_text_metrics(
        text,
        font_family,
        font_size,
        font_weight,
        font_style,
        letter_spacing,
        word_spacing,
    );
    MEMO.with(|m| m.borrow_mut().insert(key, metrics.clone()));
    metrics
}

#[cfg(test)]
thread_local! {
    /// Uncached text measurements on this thread (see
    /// `measure_text_with_spacing`).
    pub(crate) static TEXT_SHAPES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// Owned memo keys `measure_text_with_spacing` built on this thread (a
    /// copy of the text and of the family name each): TEXT-MEMO-KEY.
    pub(crate) static TEXT_MEASURE_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Shape `text` and return its metrics (uncached; see
/// `measure_text_with_spacing`).
pub(crate) fn shape_text_metrics(
    text: &str,
    font_family: &str,
    font_size: f32,
    font_weight: rustkit_css::FontWeight,
    font_style: rustkit_css::FontStyle,
    letter_spacing: f32,
    word_spacing: f32,
) -> TextMetrics {
    #[cfg(test)]
    TEXT_SHAPES.with(|n| n.set(n.get() + 1));

    let shaper = TextShaper::new();
    let chain = FontFamilyChain::from_css_value(font_family);

    match shaper.shape(
        text,
        &chain,
        font_weight,
        font_style,
        rustkit_css::FontStretch::Normal,
        font_size,
    ) {
        Ok(mut run) => {
            // Apply letter-spacing and word-spacing
            run.apply_spacing(letter_spacing, word_spacing);
            run.metrics
        }
        Err(_) => {
            // Fallback to simple measurement with spacing
            let mut metrics = measure_text_simple(text, font_size);
            // Apply letter-spacing (one per character)
            let char_count = text.chars().count();
            metrics.width += letter_spacing * char_count as f32;
            // Apply word-spacing (one per whitespace)
            let space_count = text.chars().filter(|c| c.is_whitespace()).count();
            metrics.width += word_spacing * space_count as f32;
            metrics
        }
    }
}

/// A text control's [`forms::TextInputSpacing`]: its style's spacing in px
/// at `font_size`, and its `text-transform`.
pub(crate) fn text_input_spacing(style: &rustkit_css::ComputedStyle, font_size: f32) -> crate::forms::TextInputSpacing {
    let (letter_spacing, word_spacing) = style_spacing_px(style, font_size);
    crate::forms::TextInputSpacing { letter_spacing, word_spacing, text_transform: style.text_transform }
}

/// `style`'s `letter-spacing` and `word-spacing` in px at `font_size`.
pub(crate) fn style_spacing_px(style: &rustkit_css::ComputedStyle, font_size: f32) -> (f32, f32) {
    let px = |l: &Length| match *l {
        Length::Px(px) => px,
        Length::Em(em) => em * font_size,
        Length::Rem(rem) => rem * rustkit_css::root_font_px(),
        _ => 0.0,
    };
    (px(&style.letter_spacing), px(&style.word_spacing))
}

/// The position-independent part of a text command. Retain this instead
/// of the shaper's temporary glyphs. Placement, selection, ellipsis,
/// decoration and colour still come from the current display list.
#[derive(Clone, Debug, Default)]
pub(crate) struct PaintedLine {
    pub(crate) advances: Option<Vec<f32>>,
    pub(crate) faces: Option<Vec<rustkit_text::GlyphFace>>,
    pub(crate) run: Option<std::sync::Arc<GlyphRun>>,
    // Ellipsis uses the first glyph even when there is no 1:1 projection.
    pub(crate) first_face: Option<rustkit_text::GlyphFace>,
}

impl PaintedLine {
    fn new(text: &str, shaped: &ShapedRun, justify_space: f32) -> Self {
        let mut advances = char_advances_of(shaped);
        if justify_space > 0.0 {
            if let Some(adv) = advances.as_mut() {
                for (a, c) in adv.iter_mut().zip(text.chars()) {
                    if TextLine::is_word_separator(c) {
                        *a += justify_space;
                    }
                }
            }
        }
        Self {
            advances,
            faces: char_faces_of(shaped),
            run: GlyphRun::freeze(shaped, justify_space).map(std::sync::Arc::new),
            first_face: shaped.glyphs.first().map(|g| g.face),
        }
    }

    fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.advances.as_ref().map_or(0, |v| v.capacity() * size_of::<f32>())
            + self.faces.as_ref().map_or(0, |v| v.capacity() * size_of::<rustkit_text::GlyphFace>())
            + self.run.as_ref().map_or(0, |r| {
                size_of::<GlyphRun>() + 2 * size_of::<usize>() + r.face.postscript_name.capacity()
                    + r.glyphs.capacity() * size_of::<RunGlyph>()
                    + r.variations.capacity() * size_of::<(u32, f32)>()
                    + r.language.as_ref().map_or(0, String::capacity)
            })
    }
}

/// `paint_line`'s whole input and the web-font generation.
pub(crate) struct LineRunKey {
    text: String,
    family: String,
    weight: u16,
    style: rustkit_css::FontStyle,
    stretch: rustkit_css::FontStretch,
    size: u32,
    letter_spacing: u32,
    word_spacing: u32,
    justify_space: u32,
    generation: u64,
}

thread_local! {
    pub(crate) static LINE_RUN_MEMO: std::cell::RefCell<pass_memo::PassMemo<LineRunKey, PaintedLine>> =
        std::cell::RefCell::new(pass_memo::PassMemo::new(&text::TEXT_PASS_MEMO_BUDGET));
}

/// The view whose display list is built now (PASS-MEMO): painted lines it does not repeat from
/// its last list are dropped after this one. The engine calls it once per display list.
pub fn begin_paint_pass(owner: u64) {
    LINE_RUN_MEMO.with(|m| m.borrow_mut().begin(owner));
}

/// The view whose layout pass starts now (PASS-MEMO); see [`text::begin_layout_pass`].
pub fn begin_layout_pass(owner: u64) {
    text::begin_layout_pass(owner);
    if tracing::enabled!(tracing::Level::DEBUG) {
        let (bytes, evictions) = text::pass_memo_budget();
        let (wrap_hits, wrap_misses) = text::wrap_memo_counts();
        let (line_hits, line_misses) = line_run_memo_counts();
        tracing::debug!(
            owner, bytes, evictions, wrap_hits, wrap_misses, line_hits, line_misses,
            "pass memo: layout pass begins"
        );
    }
}

/// This thread's line-run memo hits and misses so far (PASS-MEMO).
pub fn line_run_memo_counts() -> (u64, u64) {
    LINE_RUN_MEMO.with(|m| m.borrow().counts())
}

/// One line of `text` shaped in `style`, letter/word-spacing applied: the
/// single shape call behind `shape_line_advances` and `shape_line_run`.
/// Kept between display lists (PASS-MEMO, TEXT-RELAYOUT): a line a relayout
/// did not change is not shaped again; the key is compared in full.
pub(crate) fn paint_line(
    text: &str,
    style: &rustkit_css::ComputedStyle,
    font_size: f32,
    justify_space: f32,
) -> Option<PaintedLine> {
    let fresh = || {
        shape_line_uncached(text, style, font_size)
            .map(|s| PaintedLine::new(text, &s, justify_space))
    };
    if !text::pass_memo_on() {
        return fresh();
    }
    use std::hash::{Hash, Hasher};
    let (letter_spacing, word_spacing) = style_spacing_px(style, font_size);
    let generation = rustkit_text::webfonts::generation();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    style.font_family.hash(&mut h);
    style.font_weight.0.hash(&mut h);
    std::mem::discriminant(&style.font_style).hash(&mut h);
    std::mem::discriminant(&style.font_stretch).hash(&mut h);
    font_size.to_bits().hash(&mut h);
    letter_spacing.to_bits().hash(&mut h);
    word_spacing.to_bits().hash(&mut h);
    justify_space.to_bits().hash(&mut h);
    generation.hash(&mut h);
    let hash = h.finish();
    let matches = |k: &LineRunKey| {
        k.text == text
            && k.family == style.font_family
            && k.weight == style.font_weight.0
            && k.style == style.font_style
            && k.stretch == style.font_stretch
            && k.size == font_size.to_bits()
            && k.letter_spacing == letter_spacing.to_bits()
            && k.word_spacing == word_spacing.to_bits()
            && k.justify_space == justify_space.to_bits()
            && k.generation == generation
    };
    if let Some(run) = LINE_RUN_MEMO.with(|m| m.borrow_mut().get(hash, matches)) {
        if text::pass_memo_mode() == text::PassMemoMode::Verify {
            match fresh() {
                Some(fresh) => text::verify_pass_memo_hit("line-run", text, &run, &fresh),
                None => panic!(
                    "PASS-MEMO verify: the line-run memo answered {text:?} but the uncached shape \
                     failed"
                ),
            }
        }
        return Some(run);
    }
    let run = fresh()?;
    if rustkit_text::webfonts::generation() == generation {
        use std::mem::size_of;
        let bytes = size_of::<LineRunKey>() + text.len() + style.font_family.len() + 64
            + size_of::<PaintedLine>() + run.heap_bytes();
        let key = LineRunKey {
            text: text.to_owned(),
            family: style.font_family.clone(),
            weight: style.font_weight.0,
            style: style.font_style,
            stretch: style.font_stretch,
            size: font_size.to_bits(),
            letter_spacing: letter_spacing.to_bits(),
            word_spacing: word_spacing.to_bits(),
            justify_space: justify_space.to_bits(),
            generation,
        };
        if text::pass_memo_room(bytes) {
            LINE_RUN_MEMO.with(|m| m.borrow_mut().insert(hash, key, run.clone(), bytes));
        }
    }
    Some(run)
}

pub(crate) fn shape_line_uncached(
    text: &str,
    style: &rustkit_css::ComputedStyle,
    font_size: f32,
) -> Option<ShapedRun> {
    let (letter_spacing, word_spacing) = style_spacing_px(style, font_size);
    let shaper = TextShaper::new();
    let chain = FontFamilyChain::from_css_value(&style.font_family);
    let mut run = shaper
        .shape(
            text,
            &chain,
            style.font_weight,
            style.font_style,
            style.font_stretch,
            font_size,
        )
        .ok()?;
    run.apply_spacing(letter_spacing, word_spacing);
    Some(run)
}

/// The per-character projection of a shaped line: `None` when a glyph is
/// not one character (the vector cannot describe it).
pub(crate) fn char_advances_of(run: &ShapedRun) -> Option<Vec<f32>> {
    if run.glyphs.len() != run.text.chars().count() {
        return None;
    }
    Some(run.glyphs.iter().map(|g| g.advance).collect())
}

/// Per-CHAR faces from the layout shaper (FACE CONTRACT), parallel to
/// `char_advances_of` and `None` in the same cases.
pub(crate) fn char_faces_of(run: &ShapedRun) -> Option<Vec<rustkit_text::GlyphFace>> {
    if run.glyphs.len() != run.text.chars().count() {
        return None;
    }
    Some(run.glyphs.iter().map(|g| g.face).collect())
}

/// Per-CHAR advances from the layout shaper, letter/word-spacing applied
/// (ADVANCE CONTRACT, text-stack unification 2026-07-11). Returns None when
/// shaping fails or when glyph count != char count (ligature clusters) — the
/// renderer then falls back to its own advances instead of misaligning.
pub fn shape_line_advances(
    text: &str,
    style: &rustkit_css::ComputedStyle,
    font_size: f32,
) -> Option<Vec<f32>> {
    paint_line(text, style, font_size, 0.0)?.advances
}

/// The frozen run for one line of `text` in `style` (SHAPED-RUN CONTRACT,
/// slice S0): the shape `shape_line_advances` projects, kept whole.
/// `justify_space` is added to each word separator before the freeze.
/// `None` when shaping fails or the run is outside the slice
/// (`GlyphRun::freeze`).
pub fn shape_line_run(
    text: &str,
    style: &rustkit_css::ComputedStyle,
    font_size: f32,
    justify_space: f32,
) -> Option<GlyphRun> {
    paint_line(text, style, font_size, justify_space)?
        .run
        .map(std::sync::Arc::unwrap_or_clone)
}

/// Simple text measurement (fallback when shaping is unavailable).
pub fn measure_text_simple(text: &str, font_size: f32) -> TextMetrics {
    // Approximate metrics based on font size
    // Typical Latin font has ~0.5em average character width
    let avg_char_width = font_size * 0.5;
    let width = text.chars().count() as f32 * avg_char_width;

    TextMetrics {
        width,
        ..TextMetrics::with_font_size(font_size)
    }
}

/// Measure text (simplified - uses average character width approximation).
///
/// For more accurate measurement, use `measure_text_advanced`.
#[deprecated(
    since = "0.1.0",
    note = "Use measure_text_advanced for accurate measurement"
)]
pub fn measure_text(text: &str, _font_family: &str, font_size: f32) -> text::TextMetrics {
    measure_text_simple(text, font_size)
}
