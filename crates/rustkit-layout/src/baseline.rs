use crate::{
    button_box_sides, measure_text_advanced, BoxType, FormControlType, LayoutBox, Position,
    TextMetrics,
};
use rustkit_css::{BorderStyle, ComputedStyle, Float, Length};

thread_local! {
    /// Memo for [`normal_line_height`]: shaping a probe glyph per box per layout
    /// pass showed up as real time, and the answer only depends on the font.
    /// HASHER-SWAP: keyed by a font family string, so seeded.
    static NORMAL_LINE_HEIGHT_CACHE: std::cell::RefCell<
        crate::hashers::SeededMap<(String, u32, u16, u8), f32>,
    > = std::cell::RefCell::new(crate::hashers::SeededMap::default());
}

/// The font's own `line-height: normal`, in px, matching Blink's model:
/// `round(ascent) + round(descent) + line_gap`.
///
/// Two things matter here, and only the pair of them gets Chrome's answer:
///
/// 1. `normal` is derived from the FONT (ascent + descent + line-gap), not from
///    a flat ratio. RustKit hardcoded `font_size * 1.2`, drifting up to ~1.2px
///    per line at 16px system-ui and compounding down the page.
/// 2. Blink rounds ascent and descent to whole pixels INDEPENDENTLY before
///    summing (SimpleFontData). So `normal` is always an integer, and line
///    boxes land on whole pixels. Summing the raw floats instead is *closer on
///    average* yet scores WORSE on the pixel meter: fractional line boxes push
///    every baseline onto a sub-pixel offset and antialiasing diverges
///    everywhere. Measured: 24/26 -> 23/26 with raw floats. Rounding is not a
///    cosmetic detail, it is the mechanism.
///
/// Verified against Chrome 148 on 20 font/size pairs drawn from the committed
/// baselines (`crates/rustkit-layout/tests/normal_line_height_probe.rs` and
/// `scripts/probe_normal_lineheight.py`): exact on 19/20.
///
/// Falls back to the flat ratio only when shaping yields no usable metrics
/// (missing font) -- same behaviour as before this existed.
pub fn normal_line_height(style: &ComputedStyle, font_size: f32) -> f32 {
    // `font-size: 0` (the usual way to remove the spaces between
    // inline-blocks): a face has no extents at size 0, so the line is as
    // tall as its inline-blocks and no more. The shaper is not asked: it
    // answers for a default size, and the line was 18px tall around a 10px
    // inline-block where Chromium 143 has 10.
    if font_size <= 0.0 {
        return 0.0;
    }
    let key = (
        style.font_family.clone(),
        font_size.to_bits(),
        style.font_weight.0,
        style.font_style as u8,
    );
    if let Some(px) = NORMAL_LINE_HEIGHT_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return px;
    }

    let m = measure_text_advanced(
        "x",
        &style.font_family,
        font_size,
        style.font_weight,
        style.font_style,
    );
    let px = if m.ascent > 0.0 {
        used_font_line_height(&m)
    } else {
        font_size * rustkit_css::NORMAL_LINE_HEIGHT_FALLBACK_RATIO
    };

    NORMAL_LINE_HEIGHT_CACHE.with(|c| c.borrow_mut().insert(key, px));
    px
}

/// Blink's `normal` line height for one face's extents:
/// `round(ascent) + round(descent) + round(line_gap)` (SimpleFontData rounds
/// all three; Arial at 16px is 14.48 + 3.39 + 0.52 = 18 in Chrome, and
/// 17.52 when the gap rides unrounded).
pub(crate) fn used_font_line_height(m: &TextMetrics) -> f32 {
    m.ascent.round() + m.descent.round() + m.leading.round()
}


/// Resolve a box's `line-height` to px, consulting font metrics for `normal`.
pub fn resolve_line_height(style: &ComputedStyle, font_size: f32) -> f32 {
    match style.line_height {
        // Only `normal` needs the font; skip shaping entirely otherwise.
        rustkit_css::LineHeight::Normal => normal_line_height(style, font_size),
        other => other.to_px(font_size),
    }
}

/// An absolutely positioned box that was inline-level before it was
/// blockified: its static position is on the line, so the line's alignment
/// and float shifts move it (CH2.B25b).
pub(crate) fn is_inline_level_oof(b: &LayoutBox) -> bool {
    b.style.abspos_was_inline_level && matches!(b.position, Position::Absolute | Position::Fixed)
}

/// What closing the open line would advance the cursor by: the line box's
/// height when a line is open (anything placed on it), else nothing.
pub(crate) fn open_line_advance(
    cursor_x: f32,
    tallest: f32,
    bottom_edge: f32,
    extents: (f32, f32),
    strut: (f32, f32),
) -> f32 {
    if cursor_x > 0.0 || tallest > 0.0 {
        line_advance(tallest, bottom_edge, extents, strut)
    } else {
        0.0
    }
}

/// Height of a closing line box (CSS2 §10.8.1): the members sit on one
/// baseline, so the box spans the largest extent above it plus the largest
/// below it, and the container's strut floors both. `tallest` / `bottom_edge`
/// are the block-children loops' older accounting — the tallest member, and
/// bottom-edge members plus the strut descent — kept as floors for the
/// members the align pass leaves at the line top.
pub(crate) fn line_advance(tallest: f32, bottom_edge: f32, extents: (f32, f32), strut: (f32, f32)) -> f32 {
    tallest
        .max(bottom_edge)
        .max(extents.0.max(strut.0) + extents.1.max(strut.1))
}

/// Line height of ONE shaped text run: the box's `line-height`, except that
/// under `normal` the run's own extents win when they are taller. A run's
/// metrics are the union of every face it used (`TextShaper::shape` folds
/// in the fallback faces), and Blink sizes a `normal` line box from the
/// used faces, not the primary alone (NGInlineBoxState::AccumulateUsedFonts):
/// "☕ coffee" at 16px system-ui is a 26px line in Chrome (emoji face 20 + 6),
/// not the primary face's 18. An explicit `line-height` ignores the used
/// faces, as in Chrome (the 24px control on the repro stays 24).
///
/// Layout (`layout_text*`) and paint (`render_text`) MUST both go through
/// here — the half-leading that seats the baseline is derived from it.
pub fn run_line_height(style: &ComputedStyle, font_size: f32, metrics: &TextMetrics) -> f32 {
    let base = resolve_line_height(style, font_size);
    if !matches!(style.line_height, rustkit_css::LineHeight::Normal) || metrics.ascent <= 0.0 {
        return base;
    }
    base.max(used_font_line_height(metrics))
}

/// Distance from a line's top to the baseline of a text run, as Blink seats it:
/// ascent and descent are whole pixels (SkScalarRoundToScalar) and the leading
/// above the text is FLOORED (`CalculateLeadingSpace`), the remainder going
/// below. A 16px run with ascent 15.47 / descent 3.38 on a 27.2px line sits at
/// floor((27.2 - 18) / 2) + 15 = 19, not 4.18 + 15.47 = 19.65: seated on the
/// fractional sum, every line whose top lands below .35 painted one row low.
/// The leading is SIGNED (see `half_leading`): a `line-height: 1` heading with
/// a taller content area seats its baseline above where a zero floor put it.
pub(crate) fn blink_baseline_offset(line_height: f32, ascent: f32, descent: f32) -> f32 {
    let (ascent, descent) = (ascent.round(), descent.round());
    half_leading(line_height, ascent, descent).floor() + ascent
}

/// Half-leading of a line: half of `line-height` minus the content area
/// (ascent + descent), SIGNED. CSS2 §10.8.1 puts no floor on it — when the
/// line-height is smaller than the content area the leading is negative and
/// the glyphs overflow the line box equally above and below, which is what
/// every `line-height: 1` heading and `line-height: 0.9` display line on a
/// real page relies on (a 40px system-ui heading has a 47px content area).
/// Until n57 six sites clamped this at zero, so such a line seated its
/// baseline a whole |half-leading| low (4px at 40px, 2px on a 14px emoji in
/// a 20px line — the chrome strip's url icon); Chrome floors it (Blink
/// `FontHeight::AddLeading`) but never clamps it.
pub fn half_leading(line_height: f32, ascent: f32, descent: f32) -> f32 {
    (line_height - (ascent + descent)) / 2.0
}

/// The metrics a run's baseline is SEATED on. Under `line-height: normal`
/// the run's united metrics (primary face + every fallback face it used,
/// see `TextShaper::shape`): Blink unites the used fonts into the line box
/// and the baseline sits at their max ascent ("☕ coffee" at 16px: 20 above).
/// Under an EXPLICIT line-height Blink skips that accumulation
/// (`NGInlineBoxState::AccumulateUsedFonts` runs only for `normal`) and
/// seats the run on the PRIMARY face alone: "🔒 secure" at 16px in a 20px
/// line has its baseline at top + 1 + 15 = 16 in Chrome, not top + 20.
/// Seating it on the emoji face put every icon-plus-label line 2–4px low.
///
/// ASCII text never reaches a fallback face, so its united metrics ARE the
/// primary's and no second probe is shaped.
pub(crate) fn seat_metrics(style: &ComputedStyle, font_size: f32, text: &str, united: &TextMetrics) -> (f32, f32) {
    if matches!(style.line_height, rustkit_css::LineHeight::Normal) || text.is_ascii() {
        return (united.ascent, united.descent);
    }
    let primary = measure_text_advanced(
        "x",
        &style.font_family,
        font_size,
        style.font_weight,
        style.font_style,
    );
    if primary.ascent > 0.0 {
        (primary.ascent, primary.descent)
    } else {
        (united.ascent, united.descent)
    }
}

/// The result of an inline box's last-line baseline search.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum LineBaseline {
    /// A baseline at this absolute y.
    At(f32),
    /// The search reached a block-flow scroll container: the box has no
    /// line baseline and stops looking in earlier content.
    Stop,
    /// Nothing in this subtree carries a baseline.
    None,
}

impl LayoutBox {
    /// Space the line-box strut leaves under an inline-level replaced element
    /// sitting on the baseline: font descent plus half-leading (CSS 2.1 §10.8).
    /// Approximation until a real line-box model exists — without it, a block
    /// containing a lone inline <img> is measurably shorter than Chrome's
    /// (the fixture-visible symptom: every .container ~6px short, compounding
    /// down the page). Computed from the CONTAINER's font/line-height, since
    /// the strut belongs to the line box, not the image.
    /// True when this inline-level box's baseline is its bottom margin edge
    /// (CSS2 §10.8.1): replaced elements (images), and atomic inlines with no
    /// in-flow line boxes. The line box then extends below the box by the
    /// strut's descent + half-leading; boxes with in-flow content carry their
    /// own below-baseline part inside their margin height instead.
    pub(crate) fn baseline_is_bottom_edge(&self) -> bool {
        if matches!(self.box_type, BoxType::Image { .. }) {
            return true;
        }
        // BARE form controls carry a SYNTHETIC baseline — the inner text
        // line's baseline (HTML UA behavior; Chrome CfT-148) — not their
        // bottom margin edge. Their below-baseline part lives INSIDE the
        // border box (form_control_baseline_hang), so the line must not
        // extend the strut descent under them: bottom-edge treatment made
        // every control line strut_descent too tall (input rows 25 vs Chrome
        // 24, a fixed 50px button line 56 vs Chrome 50), compounding per row.
        // Checkbox / radio have no inner text line: their baseline is the
        // bottom margin edge (Blink), so the strut hangs below them and a
        // sibling label's text drops to that baseline — css-selectors §4:
        // 20px checkbox + "Checkbox" label is a 23px line with the label's
        // top at +6 in Chrome.
        // Every other control (bare OR author-padded) uses the hang model.
        // Author-padded controls used to keep the bottom-edge model because
        // it "measured closer" (line 39 vs 30.3 for the pad-8 buttons) —
        // that calibration was made while the controls' MARGINS were never
        // resolved (n43); with the 4px margins in the margin box, the hang
        // model builds Chrome's 39 and the bottom-edge model overshoots to
        // 41.5 (margin box + strut descent).
        // A textarea is a scroll container (Chrome's UA `overflow: auto`),
        // so like any inline-block whose overflow is not visible its
        // baseline is the bottom margin edge (CSS2 §10.8.1) — n53
        // form-controls: a bare 32px textarea alone on a line builds a 38px
        // line in Chrome (the strut's descent hangs below it); the hang
        // model built 32 and slid every section below by 6.
        if let BoxType::FormControl(control) = &self.box_type {
            return matches!(
                control,
                FormControlType::Checkbox { .. }
                    | FormControlType::Radio { .. }
                    | FormControlType::TextArea { .. }
            );
        }
        if !self.style.display.is_atomic_inline() {
            return false;
        }
        // An inline-block with in-flow line boxes sits on its LAST line's
        // baseline (inline_block_baseline_y); one with none, or with an
        // overflow other than visible, on its bottom margin edge. The
        // overflow clause is CSS2 §10.8.1's and applies to inline-block
        // ONLY: an inline-flex/grid scroll container keeps its content
        // baseline (Blink ShouldIgnoreOverflowPropertyForInlineBlockBaseline
        // — about's `a.sponsor-btn { display: inline-flex; overflow: hidden }`
        // hung a strut descent under itself and shifted the page 3.4px).
        if self.children.is_empty() {
            return true;
        }
        let clipped = self.style.overflow_x != rustkit_css::Overflow::Visible
            || self.style.overflow_y != rustkit_css::Overflow::Visible;
        (clipped && self.style.display == rustkit_css::Display::InlineBlock)
            || self.inline_block_baseline_y().is_none()
    }

    /// CSS2 §10.8.1: the baseline of an inline-block with in-flow content is
    /// the baseline of its last line box — the last in-flow text run's last
    /// line (a wrapped `<label>` hangs its single-line siblings off its
    /// SECOND line), or, through nested blocks, the last descendant that
    /// carries a baseline (text, control, image). None when no in-flow
    /// descendant does (bottom-edge fallback). Absolute y in the box's
    /// current geometry — read BEFORE the box is shifted.
    pub(crate) fn inline_block_baseline_y(&self) -> Option<f32> {
        match self.last_line_baseline() {
            LineBaseline::At(y) => Some(y),
            LineBaseline::Stop | LineBaseline::None => None,
        }
    }

    /// Whether a block-level child is a block-flow scroll container: an
    /// `overflow` other than `visible` or `clip`, not a flex or grid
    /// container, not an atomic inline (those have their own baseline rule).
    pub(crate) fn is_block_flow_scroll_container(&self) -> bool {
        !self.style.display.is_atomic_inline()
            && !self.style.display.is_flex()
            && !self.style.display.is_grid()
            && [self.style.overflow_x, self.style.overflow_y]
                .iter()
                .any(|o| !matches!(o, rustkit_css::Overflow::Visible | rustkit_css::Overflow::Clip))
    }

    /// `inline_block_baseline_y`'s search. A scroll container's lines are
    /// not the box's (Chrome 148). In block flow the search ends at a
    /// block-flow scroll container, the last in-flow child or one nested in
    /// it, even an empty one, and even with lines in an earlier child:
    /// `Stop`, the bottom margin edge. A flex scroll container in block flow
    /// is passed over. A flex item that is a scroll container keeps its
    /// content's baseline clamped to its border box; one that ends in a
    /// block-flow scroll container has none (§8.5 then synthesizes one). netflix's FAQ answers are
    /// `overflow: hidden; max-height: 0` blocks in an inline-flex column:
    /// the hidden answers' last line set the baseline 54 px down and the
    /// line under the FAQ grew by it.
    pub(crate) fn last_line_baseline(&self) -> LineBaseline {
        let flex = self.style.display.is_flex();
        let grid = self.style.display.is_grid();
        for c in self.children.iter().rev() {
            if matches!(c.position, Position::Absolute | Position::Fixed)
                || c.float != Float::None
                || c.style.display == rustkit_css::Display::None
            {
                continue;
            }
            match &c.box_type {
                BoxType::Text(_) => {
                    let fs = match c.style.font_size {
                        Length::Px(px) => px,
                        _ => 16.0,
                    };
                    let m = measure_text_advanced(
                        "x",
                        &c.style.font_family,
                        fs,
                        c.style.font_weight,
                        c.style.font_style,
                    );
                    let (ascent, descent) = if m.ascent > 0.0 {
                        (m.ascent, m.descent)
                    } else {
                        (fs * 0.8, fs * 0.2)
                    };
                    let line_h = resolve_line_height(&c.style, fs);
                    let half_leading = half_leading(line_h, ascent, descent);
                    // Last line's baseline: the run's bottom minus the
                    // below-baseline part of one line (paint seats each
                    // line at content.y + i * line-height).
                    let bottom = c.dimensions.content.y + c.dimensions.content.height;
                    return LineBaseline::At(bottom - (half_leading + descent));
                }
                BoxType::FormControl(_) => {
                    let mb = c.dimensions.margin_box();
                    let hang = if c.baseline_is_bottom_edge() {
                        0.0
                    } else {
                        c.form_control_baseline_hang()
                    };
                    return LineBaseline::At(mb.y + mb.height - hang);
                }
                BoxType::Image { .. } => {
                    let mb = c.dimensions.margin_box();
                    return LineBaseline::At(mb.y + mb.height);
                }
                BoxType::LineBreak => continue,
                _ => {
                    if c.style.display.is_atomic_inline() && c.baseline_is_bottom_edge() {
                        let mb = c.dimensions.margin_box();
                        return LineBaseline::At(mb.y + mb.height);
                    }
                    // A flex item that is a scroll container keeps the
                    // baseline of its content, clamped to its border box
                    // (an item collapsed to `max-height: 0` sits on its
                    // bottom edge; youtube's and lyft's flex buttons hold
                    // an `overflow: hidden` text box and keep its line).
                    if flex && c.is_scroll_container_style() {
                        if let LineBaseline::At(y) = c.last_line_baseline() {
                            let bb = c.dimensions.border_box();
                            return LineBaseline::At(y.clamp(bb.y, bb.y + bb.height));
                        }
                        continue;
                    }
                    if !grid && c.is_block_flow_scroll_container() {
                        return LineBaseline::Stop;
                    }
                    // A block-level flex scroll container in block flow is
                    // passed over. An `inline-flex` one is a member of a
                    // line box, and its text is that line's (#1801 R2).
                    if !grid
                        && c.style.display.is_flex()
                        && !c.style.display.is_atomic_inline()
                        && c.is_scroll_container_style()
                    {
                        continue;
                    }
                    match c.last_line_baseline() {
                        LineBaseline::At(b) => return LineBaseline::At(b),
                        LineBaseline::Stop if !flex && !grid => return LineBaseline::Stop,
                        LineBaseline::Stop | LineBaseline::None => {}
                    }
                }
            }
        }
        match self.synthesized_flex_baseline_y() {
            Some(y) => LineBaseline::At(y),
            None => LineBaseline::None,
        }
    }

    /// An `overflow` other than `visible` or `clip`.
    pub(crate) fn is_scroll_container_style(&self) -> bool {
        [self.style.overflow_x, self.style.overflow_y]
            .iter()
            .any(|o| !matches!(o, rustkit_css::Overflow::Visible | rustkit_css::Overflow::Clip))
    }

    /// A flex container none of whose items has a baseline: css-flexbox-1
    /// §8.5 synthesizes one from the startmost item's border box, its
    /// bottom edge (Chrome 148: an inline-flex holding an empty 20px icon
    /// block sits on the icon's bottom, so a 32px button with a 1px border
    /// and the icon centred builds a 34px line at 14px, not 37). The
    /// startmost item is the first in order-modified document order on the
    /// first line, the last when the main axis is reversed (`row-reverse`,
    /// `column-reverse`), on the last line when the cross axis is
    /// (`wrap-reverse`), as Chrome 148 picks them. Lines are read from the
    /// laid-out geometry: in order, an item that starts before the previous
    /// one ends along the main axis opens a new line. None for any other
    /// box, or a flex container without items, which keep the bottom-edge
    /// baseline.
    pub(crate) fn synthesized_flex_baseline_y(&self) -> Option<f32> {
        if !self.style.display.is_flex() {
            return None;
        }
        let mut items: Vec<&LayoutBox> = self
            .children
            .iter()
            .filter(|c| {
                !matches!(c.position, Position::Absolute | Position::Fixed)
                    && c.style.display != rustkit_css::Display::None
                    && !matches!(&c.box_type, BoxType::Text(t) if t.trim().is_empty())
            })
            .collect();
        items.sort_by_key(|c| c.style.order);
        let row = self.style.flex_direction.is_row();
        let main_reversed = self.style.flex_direction.is_reverse();
        let span = |c: &LayoutBox| {
            let b = c.dimensions.border_box();
            if row { (b.x, b.x + b.width) } else { (b.y, b.y + b.height) }
        };
        let mut lines: Vec<Vec<&LayoutBox>> = Vec::new();
        let mut prev: Option<(f32, f32)> = None;
        for item in items {
            let (start, end) = span(item);
            let new_line = prev.is_none_or(|(p_start, p_end)| {
                if main_reversed { end > p_start + 0.01 } else { start + 0.01 < p_end }
            });
            if new_line {
                lines.push(Vec::new());
            }
            lines.last_mut().expect("a line was opened").push(item);
            prev = Some((start, end));
        }
        let line = if self.style.flex_wrap == rustkit_css::FlexWrap::WrapReverse {
            lines.last()?
        } else {
            lines.first()?
        };
        let item = if main_reversed { line.last()? } else { line.first()? };
        let border = item.dimensions.border_box();
        Some(border.y + border.height)
    }

    /// A drop-down select's padding + border per side (top, right, bottom, left), from its style:
    /// both are inside the control's content rect, which is its border box. The UA's are 0
    /// padding and a 1px border per side unless the author set them; `border-style: none` is no
    /// border (as `form_control_intrinsic_size` counts them). A percentage padding counts as 0
    /// here, as there; nothing pins Chrome's value for one yet.
    pub(crate) fn drop_down_edges(&self, font_size: f32) -> [f32; 4] {
        let st = &self.style;
        let px = |l: &Length| match l {
            Length::Percent(_) | Length::Auto => 0.0,
            other => other.to_px(font_size, rustkit_css::root_font_px(), 0.0),
        };
        let edge = |pad: &Length, width: &Length, style: BorderStyle, declared: bool| {
            let border = if style == BorderStyle::None {
                0.0
            } else {
                let w = px(width);
                if declared || w > 0.0 {
                    w
                } else {
                    1.0
                }
            };
            px(pad) + border
        };
        [
            edge(&st.padding_top, &st.border_top_width, st.border_top_style, st.border_declared[0]),
            edge(&st.padding_right, &st.border_right_width, st.border_right_style, st.border_declared[1]),
            edge(&st.padding_bottom, &st.border_bottom_width, st.border_bottom_style, st.border_declared[2]),
            edge(&st.padding_left, &st.border_left_width, st.border_left_style, st.border_declared[3]),
        ]
    }

    /// Distance from a form control's synthetic baseline (its inner text
    /// line's baseline) to its bottom margin edge: font descent +
    /// half-leading + author bottom padding/border. Chrome hangs exactly
    /// this much of a control below the line baseline (bare 19px input:
    /// ~4-5px), where the bottom-edge model hung the whole box + strut.
    pub(crate) fn form_control_baseline_hang(&self) -> f32 {
        let font_size = match self.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let line_height = self.style.line_height.to_px(font_size);
        let metrics = measure_text_advanced(
            "x",
            &self.style.font_family,
            font_size,
            self.style.font_weight,
            self.style.font_style,
        );
        let (ascent, descent) = if metrics.ascent > 0.0 {
            (metrics.ascent, metrics.descent)
        } else {
            (font_size * 0.8, font_size * 0.2)
        };
        // A drop-down (menulist) carries its label line centred in its content box, and Chrome
        // seats the baseline on it at a whole pixel: floor(top edge + (content - (ascent +
        // descent)) / 2 + ascent). Chrome for Testing 148, Arial 13px: 20 of 31 with `padding:
        // 8px 12px; border: none`, 14 of 19 bare. Its padding and border are inside this box's
        // content rect (a control's content rect is its border box), so read them from the style
        // as `form_control_intrinsic_size` does: the UA's 0 padding and 1px border per side unless
        // the author set them (`border-style: none` is no border).
        if let BoxType::FormControl(FormControlType::Select { size, .. }) = &self.box_type {
            if *size <= 1 {
                let [top, _, bottom, _] = self.drop_down_edges(font_size);
                let height = self.dimensions.content.height;
                let content = (height - top - bottom).max(0.0);
                let baseline = (top + (content - (ascent + descent)) / 2.0 + ascent).floor();
                return (height - baseline).max(0.0) + self.dimensions.margin.bottom;
            }
        }
        // A button with no author height (CONTROL-LINE-HANG): its label line sits on its bottom
        // padding and border, which are inside this box's content rect (a control's content rect
        // is its border box), so `dimensions.padding` reads 0 here; read them from the style as
        // `form_control_intrinsic_size` does. The label line is the one that sized the button
        // (`normal` unless the button declares a line-height) and Blink seats its baseline with
        // whole-pixel metrics (`blink_baseline_offset`). Chrome for Testing 148: the settings
        // page's `.btn` hangs 13.59 of its 36.19 below the baseline and a bare button 6 of 21,
        // so a 16px block's strut stays inside them and the line is the button's height
        // (docs/diagnostics/2026-11-21/button_line_hang_cft148.json). Hanging only the label's
        // descent (about 3.4) put the strut's 4 under the button: 36.75 for 36.19, 21.62 for 21.
        if matches!(self.box_type, BoxType::FormControl(FormControlType::Button { .. }))
            && matches!(self.style.height, Length::Auto)
        {
            let (pad, border) = button_box_sides(&self.style, font_size);
            let line = if self.style.line_height_declared {
                line_height
            } else {
                normal_line_height(&self.style, font_size)
            };
            return line - blink_baseline_offset(line, ascent, descent)
                + pad[2]
                + border[2]
                + self.dimensions.margin.bottom;
        }
        let half_leading = half_leading(line_height, ascent, descent);
        // A single-line control taller than its text line (author `height`)
        // centres the line in its content box, so half the spare height
        // hangs below the baseline too. n54 form-controls §4: a `height:
        // 50px` button read as 44.6 above + 5.4 below; under the 6px strut
        // descent that is a 50.6px line for Chrome's 50.
        let centres_its_line = match &self.box_type {
            BoxType::FormControl(FormControlType::Button { .. })
            | BoxType::FormControl(FormControlType::TextInput { .. }) => true,
            BoxType::FormControl(FormControlType::Select { size, .. }) => *size <= 1,
            _ => false,
        };
        let spare_below = if centres_its_line && !matches!(self.style.height, Length::Auto) {
            ((self.dimensions.content.height - line_height) / 2.0).max(0.0)
        } else {
            0.0
        };
        descent
            + half_leading
            + spare_below
            + self.dimensions.padding.bottom
            + self.dimensions.border_with_gutter().bottom
    }

    /// Content area of a NON-REPLACED inline box and the half-leading that
    /// centers it in its own line box.
    ///
    /// CSS2 §10.6.1: an inline's height is its content area — font ascent +
    /// descent — NOT its line-height; §10.8.1 distributes the leading half
    /// above and half below. Chrome's element rects agree (an <a> at
    /// font-size 16 / line-height 1.5 reads ~18px tall at a ~3.8px offset,
    /// never 24). Reporting the line box as the element rect put every
    /// inline element's border box a half-leading high and a leading tall —
    /// 24.9% of all Gate A failure rows on the honest local board.
    pub(crate) fn inline_content_area(&self) -> (f32, f32) {
        let font_size = match self.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let line_height = resolve_line_height(&self.style, font_size);
        let metrics = measure_text_advanced(
            "x",
            &self.style.font_family,
            font_size,
            self.style.font_weight,
            self.style.font_style,
        );
        let (ascent, descent) = if metrics.ascent > 0.0 {
            (metrics.ascent, metrics.descent)
        } else {
            (font_size * 0.8, font_size * 0.2)
        };
        // Blink's FontMetrics are whole pixels (SimpleFontData rounds ascent
        // and descent) and the leading above the text is floored
        // (FontHeight::AddLeading) — the same seat `text_line_box_extents`
        // sizes the line from and `blink_baseline_offset` paints on. The
        // rect is round(a) + round(d) tall and starts that floored leading
        // below the slot: report's 12px `.time-format` in a 32px/1 line is
        // 15 tall at baseline - 12 in Chrome 148, not 14.13 at baseline -
        // 11.6; a 16px `<a>` in a 24px line is 18 tall 3 below the top, not
        // 18.84 at 2.58. SIGNED: a line-height smaller than the content
        // area puts the rect above its slot (CSS2 §10.8.1), and the align
        // pass reads the slot as rect - half-leading, so the shift must be
        // applied for a negative value too or the line's baseline moves.
        let (ascent, descent) = (ascent.round(), descent.round());
        let content = ascent + descent;
        let half_leading = half_leading(line_height, ascent, descent).floor();
        (content, half_leading)
    }

    /// Seat a non-replaced inline's rect on its content area, a half-leading
    /// below the line top. Its direct TEXT children stay where they are: a
    /// text box is the line-height-tall slot at the line top, and paint seats
    /// the glyphs inside that slot from the run's own leading
    /// (`blink_baseline_offset`). Translating them too applied the leading
    /// twice — every `<span>`/`<a>`/`<strong>` on a line with leading painted
    /// its text below its neighbours (article-typography `.meta`, 14.4px on a
    /// 23.04px line: baseline 184 for Chrome's 181).
    ///
    /// Nested inlines (`<a><em>text</em></a>`) have no shift of their own — the
    /// outermost one carries their rects — so the rule recurses: inline rects
    /// move, text leaves at any inline depth stay, anything else (an atomic
    /// inline) moves whole. Stopping at direct children left `span > strong`
    /// text a full half-leading low (7px on a 16px/32px line).
    pub(crate) fn shift_inline_content_area(&mut self, half_leading: f32) {
        self.dimensions.content.y += half_leading;
        for sub in &mut self.children {
            // An abspos box that was inline-level is placed at the top of
            // the line slot, not of the content area (Chromium 148: inside
            // an `<a>` whose rect starts 6px down, it stays at the line's
            // top; CH2.B25b).
            if is_inline_level_oof(sub) {
                continue;
            }
            match sub.box_type {
                BoxType::Text(_) => {}
                BoxType::Inline => sub.shift_inline_content_area(half_leading),
                _ => crate::flex::translate_subtree(sub, 0.0, half_leading),
            }
        }
    }

    /// The same split for sizing a line box: the two parts sum to the
    /// line-height EXACTLY. Where a face's ascent + descent exceeds its
    /// `normal` line-height by a rounding sliver, the clamped half-leading
    /// above would make every text line that sliver taller than the run's
    /// own line boxes (4 lines read 73.69 for 73.60).
    ///
    /// The part above the baseline is a WHOLE pixel, as in Blink: a face's
    /// ascent and descent are rounded (SimpleFontData) and the half-leading
    /// added above is floored (FontHeight::AddLeading); the fraction of the
    /// line-height stays below. With the raw metrics a 36px wrapped label
    /// over a 16px/24px strut summed to 37.58 for Chrome's 37 (form-controls
    /// §5), and every such row pushed the page down by the sliver.
    pub(crate) fn text_line_box_extents(s: &ComputedStyle) -> (f32, f32) {
        let fs = match s.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let (ascent, descent) = Self::content_area_extents(s);
        let line_h = resolve_line_height(s, fs);
        let above = ascent + ((line_h - (ascent + descent)) / 2.0).floor();
        (above, (line_h - above).max(0.0))
    }

    /// The content area of a box in style `s` above and below its baseline:
    /// its font's ascent and descent in whole pixels, as Blink rounds them
    /// (SimpleFontData) and as text_line_box_extents seats a line of text.
    pub(crate) fn content_area_extents(s: &ComputedStyle) -> (f32, f32) {
        let fs = match s.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let m = measure_text_advanced("x", &s.font_family, fs, s.font_weight, s.font_style);
        if m.ascent > 0.0 {
            (m.ascent.round(), m.descent.round())
        } else {
            ((fs * 0.8).round(), (fs * 0.2).round())
        }
    }

    /// `vertical-align: text-top | text-bottom` on an atomic inline (an
    /// inline-block, inline-flex or inline-grid box, an image or a control):
    /// its extents above and below the line's baseline. CSS 2.1 §10.8.1:
    /// `text-top` puts the box's top on the top of the parent's content
    /// area and `text-bottom` its bottom on the bottom of it; the box's own
    /// baseline plays no part. `parent` is the style of the inline box the
    /// member sits in, or of the block (its strut). None for any other
    /// value or member. The one place every line pass reads the two values
    /// from: the sizing loops through line_member_baseline_extents, the
    /// align pass (apply_vertical_align) and seat_atomics_in_inline.
    /// Either extent may be negative (a box shorter than the ascent ends
    /// above the baseline); the strut floors the line box.
    /// The extents are relative to the parent's own baseline, so a parent
    /// span that is itself shifted (`vertical-align: super`, `sub`, a length)
    /// carries its text-top edge with it: seat_atomics_in_inline seats the
    /// atomics on the span's baseline, as far as the align pass shifts spans.
    pub(crate) fn text_edge_extents(&self, parent: &ComputedStyle) -> Option<(f32, f32)> {
        if !self.is_atomic_line_member() {
            return None;
        }
        let h = self.dimensions.margin_box().height;
        let (ascent, descent) = Self::content_area_extents(parent);
        match self.style.vertical_align {
            rustkit_css::VerticalAlign::TextTop => Some((ascent, h - ascent)),
            rustkit_css::VerticalAlign::TextBottom => Some((h - descent, descent)),
            _ => None,
        }
    }

    /// False for a member that does not hang its own baseline on the line's:
    /// `vertical-align: top|bottom` (from the line box's edges) and
    /// `text-top|text-bottom` (from the parent's content area,
    /// text_edge_extents). The block loops extend the strut under a
    /// bottom-edge box only when this is true.
    pub(crate) fn aligns_own_baseline(&self) -> bool {
        !matches!(
            self.style.vertical_align,
            rustkit_css::VerticalAlign::Top
                | rustkit_css::VerticalAlign::Bottom
                | rustkit_css::VerticalAlign::TextTop
                | rustkit_css::VerticalAlign::TextBottom
        )
    }

    /// This line member's extents above and below the line's baseline, for
    /// the line box's height (CSS2 §10.8.1: the line box spans the highest
    /// box top to the lowest box bottom once every member sits on the
    /// baseline, the strut included). Mirrors apply_vertical_align's
    /// placement arms. None for members the align pass leaves at the line
    /// top: `vertical-align: top|bottom` boxes,
    /// which hang from the line edge and swallow the strut instead of
    /// stacking on its descent; `middle` keeps the loop's own accounting
    /// (it centres on the container's x-height, not on this box's font).
    /// An atomic `text-top|text-bottom` member's extents come from `parent`'s
    /// content area (text_edge_extents); `parent` is the style of the inline
    /// box or block the member sits in.
    /// Reads the member's current geometry.
    pub(crate) fn line_member_baseline_extents(&self, parent: &ComputedStyle) -> Option<(f32, f32)> {
        if matches!(
            self.style.vertical_align,
            rustkit_css::VerticalAlign::Top
                | rustkit_css::VerticalAlign::Bottom
                | rustkit_css::VerticalAlign::Middle
        ) {
            return None;
        }
        if let Some(extents) = self.text_edge_extents(parent) {
            return Some(extents);
        }
        // A non-atomic inline sits on the baseline as a line of text in its
        // own font (its rect is only the content area; the line sees the
        // line-height split).
        if matches!(self.box_type, BoxType::Text(_)) {
            return Some(Self::text_line_box_extents(&self.style));
        }
        // The atomic inlines inside it are on the same line, at any depth
        // of inline boxes (CSS2 10.8: the line box holds every inline-level
        // box on the line, not only the container's own children). Left
        // out, `<a><img></a>` gave the line only the link's font: a linked
        // 30px image under `font-size: 0` made a line 0 tall and the next
        // block was laid over the image (16 at the default size).
        if matches!(self.box_type, BoxType::Inline) {
            let (mut above, mut below) = Self::text_line_box_extents(&self.style);
            self.for_each_atomic_in_inline(&mut |atomic, atomic_parent| {
                if let Some((a, b)) = atomic.line_member_baseline_extents(atomic_parent) {
                    above = above.max(a);
                    below = below.max(b);
                }
            });
            // The inline boxes inside it are on the line too, each as a
            // line of text in its own font (CSS2 10.8.1 counts every
            // inline box on the line). Left out, `<span><b style="font-
            // size:16px">Hi</b></span>` under `font-size: 0` gave the line
            // only the span's 0px font and the next block was laid over
            // the text (develop's 16px strut hid it); the same for nav
            // links whose font is restored inside a `font-size: 0` row.
            for c in &self.children {
                if c.style.display == rustkit_css::Display::None
                    || c.float != Float::None
                    || matches!(c.position, Position::Absolute | Position::Fixed)
                    || !matches!(c.box_type, BoxType::Inline)
                {
                    continue;
                }
                if let Some((a, b)) = c.line_member_baseline_extents(&self.style) {
                    above = above.max(a);
                    below = below.max(b);
                }
            }
            return Some((above, below));
        }
        let h = self.dimensions.margin_box().height;
        let above = if matches!(self.box_type, BoxType::FormControl(_))
            && !self.baseline_is_bottom_edge()
        {
            (h - self.form_control_baseline_hang()).max(0.0)
        } else if self.baseline_is_bottom_edge() {
            h
        } else if self.style.display.is_atomic_inline() {
            let d = &self.dimensions;
            let top = d.content.y - d.margin.top - d.border.top - d.padding.top;
            // Whole pixels, for the same reason as text_line_box_extents: the
            // inner baseline is a stack of line boxes plus a text ascent
            // whose fraction belongs BELOW it (a wrapped 2 x 18px label reads
            // 31.54 here; Blink's is 18 + 13 = 31).
            (self.inline_block_baseline_y()? - top + 0.01).floor()
        } else {
            return None;
        };
        Some((above, (h - above).max(0.0)))
    }

    /// Calls `f` with each atomic inline-level box (inline-block, image,
    /// control) inside this inline box, through any depth of inline boxes.
    pub(crate) fn for_each_atomic_in_inline(&self, f: &mut dyn FnMut(&LayoutBox, &ComputedStyle)) {
        for c in &self.children {
            if c.style.display == rustkit_css::Display::None
                || c.float != Float::None
                || matches!(c.position, Position::Absolute | Position::Fixed)
            {
                continue;
            }
            if c.is_atomic_line_member() {
                f(c, &self.style);
            } else if matches!(c.box_type, BoxType::Inline) {
                c.for_each_atomic_in_inline(f);
            }
        }
    }

    /// An inline-block, inline-flex or inline-grid box, an image or a form
    /// control: a box that sits on a line as one unit.
    pub(crate) fn is_atomic_line_member(&self) -> bool {
        self.style.display.is_atomic_inline()
            || matches!(self.box_type, BoxType::Image { .. } | BoxType::FormControl(_))
    }

    /// The tallest margin box among the atomic inlines inside this inline
    /// box (0 with none): the floor the block loops keep for a line's
    /// height, as for an atomic inline that is their own child.
    pub(crate) fn tallest_atomic_in_inline(&self) -> f32 {
        let mut tallest = 0.0f32;
        self.for_each_atomic_in_inline(&mut |atomic, _| {
            tallest = tallest.max(atomic.dimensions.margin_box().height);
        });
        tallest
    }

    /// Seats the atomic inlines inside this inline box on the line's
    /// baseline. An inline box lays its children out at its own top; once
    /// the box is on the baseline, a box inside it whose baseline is its
    /// bottom edge (or its last line) would hang below the line. One the
    /// align pass does not seat (`vertical-align: top|bottom|middle`) goes
    /// back to the line top, where it is left when it is the block's own
    /// child.
    pub(crate) fn seat_atomics_in_inline(&mut self, baseline_y: f32, line_top: f32) {
        for c in &mut self.children {
            if c.style.display == rustkit_css::Display::None
                || c.float != Float::None
                || matches!(c.position, Position::Absolute | Position::Fixed)
            {
                continue;
            }
            if c.is_atomic_line_member() {
                let target = match c.line_member_baseline_extents(&self.style) {
                    Some((above, _)) => baseline_y - above,
                    None => line_top,
                };
                let d = &c.dimensions;
                let top = d.content.y - d.margin.top - d.border.top - d.padding.top;
                let dy = target - top;
                if dy.abs() > 0.01 {
                    crate::flex::translate_subtree(c, 0.0, dy);
                }
            } else if matches!(c.box_type, BoxType::Inline) {
                c.seat_atomics_in_inline(baseline_y, line_top);
            }
        }
    }

    pub(crate) fn inline_strut_descent(&self) -> f32 {
        let font_size = match self.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let line_height = resolve_line_height(&self.style, font_size);
        let metrics = measure_text_advanced(
            "x",
            &self.style.font_family,
            font_size,
            self.style.font_weight,
            self.style.font_style,
        );
        let (ascent, descent) = if metrics.ascent > 0.0 {
            (metrics.ascent, metrics.descent)
        } else {
            (font_size * 0.8, font_size * 0.2)
        };
        let half_leading = half_leading(line_height, ascent, descent);
        descent + half_leading
    }

    /// Get line height for text layout.
    pub(crate) fn get_line_height(&self) -> f32 {
        let font_size = match self.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        resolve_line_height(&self.style, font_size)
    }
}
