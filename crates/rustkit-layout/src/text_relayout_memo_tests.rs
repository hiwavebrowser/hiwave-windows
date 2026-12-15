//! TEXT-RELAYOUT: a relayout after a small change must not shape the paragraphs it did not touch.
//!
//! Census2x's text page (2.6M characters, ibm.com's 2x) took about 18 s per small DOM change in
//! HiWave against Chrome's few ms: every layout lays the document out from the root, wrapping shapes
//! every paragraph again (an overflow window and the line, per line), and the display list shapes
//! every line once more. The shaped-text memo (`SHAPED_TEXT_MEMO_BYTES`) holds about 200-350k
//! characters' worth of runs; past that a pass laps it and everything goes back through Core Text.
//!
//! The count here is characters handed to the shaper (`shaped_chars`: every call, memo hit or
//! not), over a layout and a display list, not time. Run by `cargo test -p rustkit-layout` (CI's
//! f1 test job).

use super::*;
use crate::text::shaped_chars;

/// Natural prose (from `float_line_wrap_tests`), made distinct per paragraph.
const PARA: &str = "A web browser is an application for accessing websites. When a user \
                    requests a web page from a particular website, the browser retrieves \
                    its files from a web server and then displays the page on the user's \
                    screen. Browsers run on a range of devices, including desktops, \
                    laptops, tablets, and smartphones, and the most used one is Chrome.";

const PARAGRAPHS: usize = 120;

fn paragraph(i: usize, edited: bool) -> String {
    if edited {
        format!("Paragraph {i}, edited: {PARA}")
    } else {
        format!("Paragraph {i}: {PARA}")
    }
}

/// A fresh box tree (as every engine relayout builds one): a body of `PARAGRAPHS` paragraphs,
/// the `changed` one with new text.
fn page(changed: Option<usize>) -> LayoutBox {
    let mut body = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    for i in 0..PARAGRAPHS {
        let mut p = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        p.children = vec![LayoutBox::new(
            BoxType::Text(paragraph(i, changed == Some(i))),
            ComputedStyle::new(),
        )];
        body.children.push(p);
    }
    body
}

/// Lay `body` out 400px wide and build its display list; the characters shaped doing so, and
/// every text box's lines.
fn pass(mut body: LayoutBox) -> (usize, Vec<Vec<(String, u32, u32)>>) {
    let before = shaped_chars();
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 400.0, 0.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    body.layout_with_collapse(&cb, &mut mc, &mut fc);
    let list = DisplayList::build(&body);
    assert!(!list.commands.is_empty(), "the page paints");
    let shaped = shaped_chars() - before;
    (shaped, lines_of(&body))
}

/// Each text box's lines: text, width and x offset (as bits: equal means the same layout).
fn lines_of(b: &LayoutBox) -> Vec<Vec<(String, u32, u32)>> {
    fn walk(b: &LayoutBox, out: &mut Vec<Vec<(String, u32, u32)>>) {
        if let (BoxType::Text(_), Some(lines)) = (&b.box_type, &b.text_lines) {
            out.push(
                lines
                    .iter()
                    .map(|l| (l.text.clone(), l.width.to_bits(), l.x_offset.to_bits()))
                    .collect(),
            );
        }
        for c in &b.children {
            walk(c, out);
        }
    }
    let mut out = Vec::new();
    walk(b, &mut out);
    out
}

/// Runs `round` until it happens with the web-font generation unchanged (other tests install web
/// fonts on their threads, which drops the text memos).
fn steady<T>(mut round: impl FnMut() -> T) -> T {
    for _ in 0..10 {
        let generation = rustkit_text::webfonts::generation();
        let out = round();
        if rustkit_text::webfonts::generation() == generation {
            return out;
        }
    }
    panic!("the web-font generation never held still");
}

#[test]
fn a_relayout_after_one_paragraph_changed_shapes_only_that_paragraph() {
    let changed = PARAGRAPHS / 2;
    // What laying out and painting the changed paragraph alone shapes, with no memo of it.
    let alone = || {
        let mut body = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        let mut p = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        p.children = vec![LayoutBox::new(
            BoxType::Text(paragraph(changed, true)),
            ComputedStyle::new(),
        )];
        body.children.push(p);
        crate::text::PASS_MEMO_OFF.with(|off| off.set(true));
        let (n, _) = pass(body);
        crate::text::PASS_MEMO_OFF.with(|off| off.set(false));
        n
    };
    let ((first, _), (second, lines), own) = steady(|| {
        let first = pass(page(None));
        let second = pass(page(Some(changed)));
        (first, second, alone())
    });
    eprintln!(
        "{PARAGRAPHS} paragraphs: first pass shaped {first} characters, the relayout after one \
         changed shaped {second}; that paragraph alone, laid out and painted: {own}"
    );
    assert!(
        first > PARAGRAPHS * PARA.len(),
        "the first pass shapes every paragraph: {first}"
    );
    if crate::text::pass_memo_mode() == crate::text::PassMemoMode::Verify {
        // Verify mode shapes every hit again to check it: the count is the default mode's.
        let (hits, _) = crate::text::wrap_memo_counts();
        eprintln!("verify mode: {hits} wrap hits checked against the uncached wrap on this thread");
        assert!(
            hits >= PARAGRAPHS as u64 - 1,
            "the relayout's hits were verified"
        );
        return;
    }
    // The changed paragraph is wrapped and painted again (overflow windows, lines, the display
    // list: what it costs alone); the other 119 are not shaped at all.
    assert!(
        second <= own + own / 10,
        "the relayout shaped {second} characters; the changed paragraph alone shapes {own} \
         (the first pass: {first})"
    );
    assert_eq!(lines.len(), PARAGRAPHS, "every paragraph has its lines");
}

/// The display list's commands, as text (equal lists paint the same).
fn painted(body: &LayoutBox) -> Vec<String> {
    DisplayList::build(body)
        .commands
        .iter()
        .map(|c| format!("{c:?}"))
        .collect()
}

fn laid(mut body: LayoutBox, width: f32) -> LayoutBox {
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, width, 0.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    body.layout_with_collapse(&cb, &mut mc, &mut fc);
    body
}

/// Memo off for the closure (the reference).
fn without_memo<T>(f: impl FnOnce() -> T) -> T {
    crate::text::PASS_MEMO_OFF.with(|off| off.set(true));
    let out = f();
    crate::text::PASS_MEMO_OFF.with(|off| off.set(false));
    out
}

#[test]
fn direct_text_leaf_matches_stacking_walk_with_clip_selection_and_caret() {
    let mut block = ComputedStyle::new();
    block.overflow_x = rustkit_css::Overflow::Hidden;
    block.text_overflow = rustkit_css::TextOverflow::Ellipsis;
    let mut parent = LayoutBox::new(BoxType::Block, block);
    parent.dimensions.content = Rect::new(2.0, 4.0, 60.0, 20.0);
    let mut child = LayoutBox::new(BoxType::Text("selected text here".into()), ComputedStyle::new());
    child.dimensions.content = Rect::new(2.0, 4.0, 180.0, 20.0);
    child.node_id = Some(7);
    child.text_sources.push(TextSource { node: 7, at: 0, skip: 0, len: 18, collapsible: true });
    assert!(DisplayList::plain_text_leaf(&child));
    parent.children.push(child);
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.dimensions.content = Rect::new(0.0, 0.0, 400.0, 200.0);
    root.children.push(parent);
    let paint = |b: &LayoutBox| {
        DisplayList::build_with_selection(b, HashMap::from([(7, (1, 3))]), Some((7, 2))).commands
    };
    let direct = paint(&root);
    assert!(direct.iter().any(|c| matches!(c, DisplayCommand::Caret { .. })));
    assert!(direct.iter().any(|c| matches!(c, DisplayCommand::PushClip(_))));
    assert!(root.children[0].stack_order.0.borrow().is_none());
    assert_eq!(root.hit_test(10.0, 10.0).unwrap().node_id, Some(7));
    assert_ne!(root.hit_test(90.0, 10.0).unwrap().node_id, Some(7));
    // An inert stacking record forces the general path without changing paint.
    let child = &mut root.children[0].children[0];
    child.stacking_context = Some(StackingContext::default());
    assert!(!DisplayList::plain_text_leaf(child));
    assert_eq!(direct, paint(&root));
}

#[test]
fn retained_text_reuses_glyphs_but_distinguishes_justification() {
    let (plain, spaced, repeated, hits, misses) = steady(|| {
        crate::text::clear_pass_memos();
        crate::begin_paint_pass(84);
        let mut style = ComputedStyle::new();
        let line = |s: &ComputedStyle, space| paint_line("a b", s, 16.0, space).unwrap();
        let plain = line(&style, 0.0);
        let (h, m) = line_run_memo_counts();
        let spaced = line(&style, 3.0);
        crate::begin_paint_pass(84);
        style.color = rustkit_css::Color::from_rgb(35, 75, 128);
        let repeated = line(&style, 3.0);
        let (h1, m1) = line_run_memo_counts();
        (plain, spaced, repeated, h1 - h, m1 - m)
    });
    assert_eq!((hits, misses), (1, 1));
    let mut expected = plain.advances.unwrap();
    expected[1] += 3.0;
    assert_eq!(spaced.advances, Some(expected));
    assert_eq!(repeated.advances, spaced.advances);
    assert_eq!(repeated.faces, spaced.faces);
    match (spaced.run, repeated.run) {
        (Some(a), Some(b)) => assert!(std::sync::Arc::ptr_eq(&a, &b)),
        (None, None) => {} // Shapers without a face identity use the character path.
        _ => panic!("the same line changed rendering paths"),
    }
}

#[test]
fn a_relayout_from_the_memo_lays_out_and_paints_as_without_it() {
    let changed = 7;
    let (memo_lines, memo_paint, ref_lines, ref_paint) = steady(|| {
        crate::text::clear_pass_memos();
        crate::begin_layout_pass(1);
        crate::begin_paint_pass(1);
        let first = laid(page(None), 400.0);
        let _ = painted(&first);
        crate::begin_layout_pass(1);
        crate::begin_paint_pass(1);
        let second = laid(page(Some(changed)), 400.0);
        let memo = (lines_of(&second), painted(&second));
        let reference = without_memo(|| {
            let b = laid(page(Some(changed)), 400.0);
            (lines_of(&b), painted(&b))
        });
        (memo.0, memo.1, reference.0, reference.1)
    });
    assert_eq!(memo_lines, ref_lines, "the lines are the uncached wrap's");
    assert_eq!(
        memo_paint, ref_paint,
        "the display list is the uncached one"
    );
}

#[test]
fn a_pass_drops_what_the_pass_before_it_used_and_it_did_not() {
    crate::text::clear_pass_memos();
    let one = |text: &str| {
        let mut body = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        body.children = vec![LayoutBox::new(
            BoxType::Text(text.to_string()),
            ComputedStyle::new(),
        )];
        laid(body, 400.0)
    };
    let a = format!("First page. {PARA}");
    let b = format!("Second page. {PARA}");
    crate::begin_layout_pass(1);
    let _ = one(&a);
    let held_a = crate::text::wrap_memo_bytes();
    assert!(held_a > 0, "the wrap is kept");
    crate::begin_layout_pass(1);
    let _ = one(&b);
    // A's wrap is still held: the pass after it may come back to it.
    assert!(crate::text::wrap_memo_bytes() > held_a);
    crate::begin_layout_pass(1);
    let _ = one(&b);
    let (hits, misses) = crate::text::wrap_memo_counts();
    crate::begin_layout_pass(1);
    // Two passes without A: it is gone, and a layout of it misses.
    let _ = one(&a);
    let (hits2, misses2) = crate::text::wrap_memo_counts();
    assert_eq!((hits2 - hits, misses2 - misses), (0, 1), "A was dropped");
    // Another view's pass in between does not evict this view's entries.
    crate::begin_layout_pass(1);
    let _ = one(&a);
    crate::begin_layout_pass(2);
    let _ = one(&b);
    crate::begin_layout_pass(1);
    let (h0, m0) = crate::text::wrap_memo_counts();
    let _ = one(&a);
    let (h1, m1) = crate::text::wrap_memo_counts();
    assert_eq!(
        (h1 - h0, m1 - m0),
        (1, 0),
        "view 1 keeps its wrap across view 2's pass"
    );
}

#[test]
fn a_new_web_font_set_or_another_size_is_wrapped_and_painted_again() {
    crate::text::clear_pass_memos();
    let sized = |px: f32| {
        let mut s = ComputedStyle::new();
        s.font_size = Length::Px(px);
        let mut body = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        body.children = vec![LayoutBox::new(BoxType::Text(format!("Sized. {PARA}")), s)];
        laid(body, 400.0)
    };
    crate::begin_layout_pass(1);
    crate::begin_paint_pass(1);
    let base = sized(16.0);
    let _ = painted(&base);
    // A page zoom or a font-size change reaches the text as another size: a miss, and the lines
    // are the uncached ones at that size.
    let (_, m0) = crate::text::wrap_memo_counts();
    let zoomed = sized(24.0);
    let (_, m1) = crate::text::wrap_memo_counts();
    assert!(m1 > m0, "another size is wrapped again");
    let reference = without_memo(|| lines_of(&sized(24.0)));
    assert_eq!(lines_of(&zoomed), reference);
    // A web-font set that changes the generation (where a registry exists) drops both memos'
    // answers: the same text is wrapped and its lines shaped again.
    let generation = rustkit_text::webfonts::generation();
    rustkit_text::webfonts::install("text-relayout-memo-generation", &[]);
    if rustkit_text::webfonts::generation() != generation {
        let (_, w0) = crate::text::wrap_memo_counts();
        let (_, l0) = crate::line_run_memo_counts();
        let again = sized(16.0);
        let _ = painted(&again);
        let (_, w1) = crate::text::wrap_memo_counts();
        let (_, l1) = crate::line_run_memo_counts();
        assert!(w1 > w0, "the wrap is not answered under the old fonts");
        assert!(
            l1 > l0,
            "the painted lines are not answered under the old fonts"
        );
    }
    rustkit_text::webfonts::clear();
}

/// One wrap input (every field of `PassWrapKey` but the generation, which a web-font set moves).
#[derive(Clone)]
struct WrapIn {
    text: String,
    primary: String,
    fallbacks: Vec<String>,
    weight: u16,
    style: rustkit_css::FontStyle,
    stretch: rustkit_css::FontStretch,
    size: f32,
    first_line_max_width: f32,
    max_width: f32,
    word_break: rustkit_css::WordBreak,
    overflow_wrap: rustkit_css::OverflowWrap,
    starts_mid_line: bool,
    white_space: rustkit_css::WhiteSpace,
    letter_spacing: f32,
    word_spacing: f32,
}

impl WrapIn {
    fn wrap(&self) -> String {
        let chain = crate::text::FontFamilyChain {
            primary: self.primary.clone(),
            fallbacks: self.fallbacks.clone(),
        };
        let lines = crate::text::TextShaper::new()
            .with_spacing(self.letter_spacing, self.word_spacing)
            .wrap_text_lines(
                &self.text,
                &chain,
                rustkit_css::FontWeight(self.weight),
                self.style,
                self.stretch,
                self.size,
                self.first_line_max_width,
                self.max_width,
                self.word_break,
                self.overflow_wrap,
                self.starts_mid_line,
                self.white_space,
            )
            .expect("wraps");
        format!("{lines:#?}")
    }
}

/// Every key field, changed alone, misses, and what it answers is the uncached wrap or run (the
/// keys hold every input; R1 on #1639).
#[test]
fn each_key_field_changed_alone_misses_and_answers_as_uncached() {
    use rustkit_css::{FontStretch, FontStyle, OverflowWrap, WhiteSpace, WordBreak};
    crate::text::clear_pass_memos();
    crate::begin_layout_pass(77);
    crate::begin_paint_pass(77);
    let base = WrapIn {
        text: "Keyed text, wrapped narrow: officially efficient AV To.".into(),
        primary: "Helvetica".into(),
        fallbacks: vec!["Arial".into()],
        weight: 400,
        style: FontStyle::Normal,
        stretch: FontStretch::Normal,
        size: 16.0,
        first_line_max_width: 120.0,
        max_width: 160.0,
        word_break: WordBreak::Normal,
        overflow_wrap: OverflowWrap::Normal,
        starts_mid_line: false,
        white_space: WhiteSpace::Normal,
        letter_spacing: 0.0,
        word_spacing: 0.0,
    };
    let edits: Vec<(&str, Box<dyn Fn(&mut WrapIn)>)> = vec![
        ("text", Box::new(|w| w.text.push_str(" more"))),
        ("primary", Box::new(|w| w.primary = "Times".into())),
        (
            "fallbacks",
            Box::new(|w| w.fallbacks = vec!["Courier".into()]),
        ),
        ("weight", Box::new(|w| w.weight = 700)),
        ("style", Box::new(|w| w.style = FontStyle::Italic)),
        ("stretch", Box::new(|w| w.stretch = FontStretch::Condensed)),
        ("size", Box::new(|w| w.size = 19.0)),
        (
            "first_line_max_width",
            Box::new(|w| w.first_line_max_width = 60.0),
        ),
        ("max_width", Box::new(|w| w.max_width = 90.0)),
        (
            "word_break",
            Box::new(|w| w.word_break = WordBreak::BreakAll),
        ),
        (
            "overflow_wrap",
            Box::new(|w| w.overflow_wrap = OverflowWrap::Anywhere),
        ),
        ("starts_mid_line", Box::new(|w| w.starts_mid_line = true)),
        (
            "white_space",
            Box::new(|w| w.white_space = WhiteSpace::PreWrap),
        ),
        ("letter_spacing", Box::new(|w| w.letter_spacing = 2.0)),
        ("word_spacing", Box::new(|w| w.word_spacing = 5.0)),
    ];
    // Each row's outcome, gathered in a round that `steady` repeats if another test's web-font
    // change (EPOCH) lands in it, then asserted.
    let wrap_rows = steady(|| {
        crate::text::clear_pass_memos();
        crate::begin_layout_pass(77);
        let _ = base.wrap();
        edits
            .iter()
            .map(|(field, edit)| {
                let mut changed = base.clone();
                edit(&mut changed);
                let (_, m0) = crate::text::wrap_memo_counts();
                let got = changed.wrap();
                let (_, m1) = crate::text::wrap_memo_counts();
                let fresh = without_memo(|| changed.wrap());
                let (h0, _) = crate::text::wrap_memo_counts();
                let again = base.wrap();
                let (h1, _) = crate::text::wrap_memo_counts();
                let base_fresh = without_memo(|| base.wrap());
                (*field, m1 > m0, got == fresh, h1 > h0, again == base_fresh)
            })
            .collect::<Vec<_>>()
    });
    for (field, missed, same, base_hit, base_same) in wrap_rows {
        assert!(missed, "wrap: changing {field} alone must miss");
        assert!(same, "wrap: {field} answers as uncached");
        // The base is still answered (a hit) and still right.
        assert!(base_hit, "wrap: the unchanged input hits after {field}");
        assert!(
            base_same,
            "wrap: the base answers as uncached after {field}"
        );
    }

    // The painted line run: text, family, weight, style, stretch, size, letter/word-spacing.
    let run = |text: &str, s: &ComputedStyle, size: f32| {
        format!(
            "{:#?}",
            crate::shape_line_run(text, s, size, 0.0).expect("shapes")
        )
    };
    let base_style = {
        let mut s = ComputedStyle::new();
        s.font_family = "Helvetica".into();
        s
    };
    let line = "A painted line, AV To.";
    type StyleEdit = Box<dyn Fn(&mut ComputedStyle, &mut String, &mut f32)>;
    let style_edits: Vec<(&str, StyleEdit)> = vec![
        ("text", Box::new(|_, t, _| t.push('!'))),
        ("family", Box::new(|s, _, _| s.font_family = "Times".into())),
        (
            "weight",
            Box::new(|s, _, _| s.font_weight = rustkit_css::FontWeight(700)),
        ),
        (
            "style",
            Box::new(|s, _, _| s.font_style = FontStyle::Italic),
        ),
        (
            "stretch",
            Box::new(|s, _, _| s.font_stretch = FontStretch::Expanded),
        ),
        ("size", Box::new(|_, _, z| *z = 21.0)),
        (
            "letter_spacing",
            Box::new(|s, _, _| s.letter_spacing = Length::Px(1.5)),
        ),
        (
            "word_spacing",
            Box::new(|s, _, _| s.word_spacing = Length::Px(4.0)),
        ),
    ];
    let line_rows = steady(|| {
        crate::text::clear_pass_memos();
        crate::begin_paint_pass(77);
        let _ = run(line, &base_style, 16.0);
        style_edits
            .iter()
            .map(|(field, edit)| {
                let (mut s, mut t, mut z) = (base_style.clone(), line.to_string(), 16.0f32);
                edit(&mut s, &mut t, &mut z);
                let (_, m0) = crate::line_run_memo_counts();
                let got = run(&t, &s, z);
                let (_, m1) = crate::line_run_memo_counts();
                (*field, m1 > m0, got == without_memo(|| run(&t, &s, z)))
            })
            .collect::<Vec<_>>()
    });
    for (field, missed, same) in line_rows {
        assert!(missed, "line run: changing {field} alone must miss");
        assert!(same, "line run: {field} answers as uncached");
    }

    // The web-font generation: the same input under a new face set misses in both. The line-run
    // round cleared the wrap memo too, so `base` is wrapped again first and seen to hit: the miss
    // below is then the generation's, not an empty memo's (#1639 R1 note).
    let _ = base.wrap();
    let (h0, _) = crate::text::wrap_memo_counts();
    let _ = base.wrap();
    assert!(
        crate::text::wrap_memo_counts().0 > h0,
        "wrap: base is held before the install"
    );
    let generation = rustkit_text::webfonts::generation();
    rustkit_text::webfonts::install("each-key-field-generation", &[]);
    assert_ne!(
        rustkit_text::webfonts::generation(),
        generation,
        "an install moves the generation"
    );
    let (_, w0) = crate::text::wrap_memo_counts();
    let (_, l0) = crate::line_run_memo_counts();
    let got = base.wrap();
    let painted_run = run(line, &base_style, 16.0);
    assert!(
        crate::text::wrap_memo_counts().1 > w0,
        "wrap: a new generation misses"
    );
    assert!(
        crate::line_run_memo_counts().1 > l0,
        "line run: a new generation misses"
    );
    assert_eq!(got, without_memo(|| base.wrap()));
    assert_eq!(painted_run, without_memo(|| run(line, &base_style, 16.0)));
    rustkit_text::webfonts::clear();
}

/// Verify mode (RUSTKIT_TEXT_PASS_MEMO=verify) recomputes a hit and names the field that differs.
#[test]
#[should_panic(expected = "memo `width: ")]
fn verify_mode_catches_a_wrong_entry_and_names_the_field() {
    crate::text::clear_pass_memos();
    crate::begin_layout_pass(78);
    let one = || {
        let mut body = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        body.children = vec![LayoutBox::new(
            BoxType::Text(format!("Verified. {PARA}")),
            ComputedStyle::new(),
        )];
        laid(body, 400.0)
    };
    let _ = one();
    // A key that missed an input would answer with another input's lines: plant one.
    crate::text::PASS_WRAP_MEMO.with(|m| {
        m.borrow_mut().for_each_value_mut(|lines| {
            if let Some(l) = lines.first_mut() {
                l.width += 3.0;
            }
        })
    });
    crate::text::PASS_MEMO_VERIFY.with(|v| v.set(true));
    let _ = one();
}
