//! Guards for the inline fragment union — the rect an oracle must use in place
//! of a wrapped inline's single box. See `LayoutBox::inline_fragment_union`.

use super::*;
use rustkit_css::ComputedStyle;

fn text_box(text: &str, content: Rect, lines: &[(f32, f32)]) -> LayoutBox {
    let mut b = LayoutBox::new(BoxType::Text(text.to_string()), ComputedStyle::new());
    b.dimensions.content = content;
    b.text_lines = Some(
        lines
            .iter()
            .map(|(width, x_offset)| TextLine {
                text: "x".into(),
                width: *width,
                x_offset: *x_offset,
                justify_space: 0.0,
            })
            .collect(),
    );
    b
}

fn inline_box(content: Rect) -> LayoutBox {
    let mut b = LayoutBox::new(BoxType::Inline, ComputedStyle::new());
    b.dimensions.content = content;
    b
}

/// The line height is recovered from the box, not re-derived from the
/// style: both wrap paths set `height = line_count * line_height`, and the
/// `normal` case depends on measured metrics that `resolve_line_height`
/// cannot see. A fragment list built from the style would be right only
/// where the style already agreed with the metrics.
#[test]
fn line_fragments_stack_at_the_height_the_box_was_actually_given() {
    let t = text_box("abc", Rect::new(10.0, 100.0, 90.0, 60.0), &[(90.0, 0.0); 3]);
    let frags = t
        .text_line_fragments()
        .expect("a wrapped text box has fragments");
    assert_eq!(frags.len(), 3);
    assert_eq!(frags[0].y, 100.0);
    assert_eq!(
        frags[1].y, 120.0,
        "60 / 3 lines = 20px, not the 16px default"
    );
    assert_eq!(frags[2].y, 140.0);
    assert!(frags.iter().all(|f| f.height == 20.0));
}

/// `x_offset` is per-line (alignment, and the phase-5 mid-line flow
/// offset). A union that ignored it would be left-anchored at the box
/// origin and would miss a centred or right-aligned run's right edge.
#[test]
fn a_fragment_sits_at_its_own_line_offset() {
    let t = text_box(
        "abc",
        Rect::new(10.0, 0.0, 90.0, 40.0),
        &[(50.0, 40.0), (90.0, 0.0)],
    );
    let frags = t.text_line_fragments().unwrap();
    assert_eq!((frags[0].x, frags[0].right()), (50.0, 100.0));
    assert_eq!((frags[1].x, frags[1].right()), (10.0, 100.0));
}

/// A justified line's ink reaches past `TextLine::width` by one expansion
/// per word separator; paint folds that in and so must the rect, or the
/// two disagree about where the same glyphs are.
#[test]
fn a_justified_fragment_is_as_wide_as_the_ink_paint_emits() {
    let line = TextLine {
        text: "a b c".into(),
        width: 50.0,
        x_offset: 0.0,
        justify_space: 4.0,
    };
    // "a b c" has two separators, so the line spans 50 + 2 * 4.
    assert_eq!(line.fragment_rect(0, 0.0, 0.0, 20.0, 20.0).width, 58.0);
}

/// A single-run text box has no `text_lines`; its content rect already IS
/// its one fragment. Returning an empty list would let a caller union
/// nothing and call the result an answer.
#[test]
fn an_unwrapped_text_box_has_no_fragment_list() {
    let mut b = LayoutBox::new(BoxType::Text("abc".into()), ComputedStyle::new());
    b.dimensions.content = Rect::new(0.0, 0.0, 40.0, 20.0);
    assert!(b.text_line_fragments().is_none());
}

/// The measurement this whole unit exists for, with the real numbers off
/// `article-typography`'s `pre > code`: a 16.32px-tall box, a text child
/// of 152.06 over six lines, and Chrome reporting 148.38. Note the text
/// child starts 4.51px ABOVE the element — that is the line box's
/// half-leading, and it is the trap the first cut of this function fell
/// into.
#[test]
fn a_wrapped_inline_spans_the_line_boxes_its_text_occupies() {
    let mut code = inline_box(Rect::new(280.0, 1254.03, 253.44, 16.32));
    code.children.push(text_box(
        "fn main",
        Rect::new(280.0, 1249.52, 253.44, 152.06),
        &[(253.44, 0.0); 6],
    ));
    let u = code
        .inline_fragment_union()
        .expect("a wrapped inline has a union");
    assert_eq!(
        u.y, 1254.03,
        "the union must start at the ELEMENT, not at the line box"
    );
    // 16.32 + 5 * (152.06 / 6)
    assert!(
        (u.height - 143.04).abs() < 0.01,
        "union height {} is not six of this element's fragments",
        u.height
    );
}

/// The board caught this and the unit tests did not, so it gets its own
/// guard. A non-replaced inline's fragment rect is its CONTENT AREA (font
/// ascent + descent) plus padding and border — it is not line-height
/// tall, which is why `about`'s `span.highlight` measures 17.00 in Chrome
/// under a 28.16px line box. Unioning the line boxes instead put the
/// union's top a half-leading above the element and made the `y` axis of
/// both affected elements WORSE while their `height` got better — one
/// change improving one number by breaking another, on the same box.
#[test]
fn the_union_starts_at_the_element_not_at_the_line_box_above_it() {
    // 4.51px of half-leading: the line box is 25.34 tall, the element
    // 16.32.
    let mut code = inline_box(Rect::new(0.0, 1254.03, 100.0, 16.32));
    code.children.push(text_box(
        "fn main",
        Rect::new(0.0, 1249.52, 100.0, 152.06),
        &[(100.0, 0.0); 6],
    ));
    let u = code.inline_fragment_union().unwrap();
    assert_eq!(u.y, 1254.03);
    assert!(
        u.bottom() > 1390.0,
        "the union still has to reach the last line: {u:?}"
    );
}

/// STRUCTURAL, not a magnitude threshold. A single-line inline's text
/// child is a LINE BOX and is routinely taller than the inline's content
/// area — `about`'s `span.highlight` is 18.13 against a text child of
/// 28.16 — so a "union is bigger than the box" test would invent a second
/// rect for elements that have exactly one fragment and report the
/// leading as a defect.
#[test]
fn a_single_line_inline_gets_no_union_however_tall_its_text_child_is() {
    let mut span = inline_box(Rect::new(0.0, 0.0, 60.0, 18.13));
    let mut text = LayoutBox::new(BoxType::Text("hi".into()), ComputedStyle::new());
    text.dimensions.content = Rect::new(0.0, 0.0, 60.0, 28.16);
    span.children.push(text);
    assert!(span.inline_fragment_union().is_none());

    // One recorded line is still one fragment.
    let mut one = inline_box(Rect::new(0.0, 0.0, 60.0, 18.13));
    one.children.push(text_box(
        "hi",
        Rect::new(0.0, 0.0, 60.0, 28.16),
        &[(60.0, 0.0)],
    ));
    assert!(one.inline_fragment_union().is_none());
}

/// RustKit does not size wrapped inlines one way, and the 26-case board
/// is what found it. `about`'s and `new_tab`'s wrapped `span`s are
/// already as tall as their text (28.00 against two 14px lines), so their
/// one box ALREADY spans both line boxes; stepping them down by another
/// line added 54.00 + 10.00 + 40.80 of geometry error across three cases
/// that nothing in the engine had got wrong. The trigger is a missing
/// fragment, and an element that reaches its own text is not missing one.
#[test]
fn an_inline_already_as_tall_as_its_text_gets_no_union() {
    let mut span = inline_box(Rect::new(0.0, 835.0, 200.0, 28.0));
    span.children.push(text_box(
        "Shield - Native ad/tracker blocking",
        Rect::new(0.0, 835.0, 200.0, 28.0),
        &[(200.0, 0.0); 2],
    ));
    assert!(
        span.inline_fragment_union().is_none(),
        "an element that already reaches its last line has no missing \
         fragment to add"
    );

    // Padding and border count toward the reach: gradient-radius-only's
    // span is 40.80 of content inside a 52.80 border box and its two
    // lines end at 373.40, above the box's own 379.40.
    let mut padded = inline_box(Rect::new(0.0, 332.60, 100.0, 40.80));
    padded.dimensions.padding.top = 6.0;
    padded.dimensions.padding.bottom = 6.0;
    padded.children.push(text_box(
        "Purple 1",
        Rect::new(0.0, 332.60, 100.0, 40.80),
        &[(100.0, 0.0); 2],
    ));
    assert_eq!(padded.dimensions.border_box().y, 326.60);
    assert!(padded.inline_fragment_union().is_none());
}

/// An axis the union does not extend must be BIT-IDENTICAL to the border
/// box's, not merely equal to within float noise. Deriving the unextended
/// width as `right - left` moved `pre > code`'s by 1.5e-5px on the real
/// board — harmless in itself, and exactly the kind of unexplained
/// difference between two rects that costs a later night an hour.
#[test]
fn an_axis_the_fragments_do_not_extend_is_the_border_boxs_verbatim() {
    // x = 280.03 rather than the real 280.00 ON PURPOSE: at 280.00 the
    // f32 round trip `(x + width) - x` happens to land back on `width`
    // exactly, so the first version of this guard passed with the
    // re-derivation still in place. The board's drift was real; the
    // fixture could not see it. 280.03 + 253.44 - 280.03 = 253.43997.
    let mut code = inline_box(Rect::new(280.03, 1254.03, 253.44, 16.32));
    code.children.push(text_box(
        "fn main",
        Rect::new(280.03, 1249.52, 253.44, 152.06),
        &[(253.44, 0.0); 6],
    ));
    let bb = code.dimensions.border_box();
    let u = code.inline_fragment_union().unwrap();
    assert!(
        u.x.to_bits() == bb.x.to_bits() && u.width.to_bits() == bb.width.to_bits(),
        "horizontal axes were re-derived: {} x {} against {} x {}",
        u.x,
        u.width,
        bb.x,
        bb.width
    );

    // …and a fragment that DOES stick out still widens it.
    let mut wide = inline_box(Rect::new(280.03, 1254.03, 100.0, 16.32));
    wide.children.push(text_box(
        "fn main",
        Rect::new(280.03, 1249.52, 100.0, 152.06),
        &[(253.44, 0.0); 6],
    ));
    let w = wide.inline_fragment_union().unwrap();
    assert!(
        (w.width - 253.44).abs() < 0.001,
        "a fragment wider than the box must still widen the union: {}",
        w.width
    );
}

/// Only inlines. A block's border box is already the rect Chrome reports,
/// and its text's overflow is NOT part of it — unioning there would swap a
/// too-small rect for a too-large one.
#[test]
fn a_block_never_grows_to_its_overflowing_text() {
    let mut div = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    div.dimensions.content = Rect::new(0.0, 0.0, 100.0, 20.0);
    div.children.push(text_box(
        "long",
        Rect::new(0.0, 0.0, 400.0, 60.0),
        &[(400.0, 0.0); 3],
    ));
    assert!(div.inline_fragment_union().is_none());
}

/// The walk stops at anything that is not inline formatting, for the same
/// reason: a block descendant owns its own rect and its overflow is not
/// its ancestor's.
#[test]
fn the_walk_does_not_descend_into_a_block_descendant() {
    let mut outer = inline_box(Rect::new(0.0, 0.0, 100.0, 20.0));
    let mut block = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    block.dimensions.content = Rect::new(0.0, 0.0, 400.0, 60.0);
    block.children.push(text_box(
        "long",
        Rect::new(0.0, 0.0, 400.0, 60.0),
        &[(400.0, 0.0); 3],
    ));
    outer.children.push(block);
    assert!(outer.inline_fragment_union().is_none());
}

/// A nested inline's wrapped text is part of the outer inline's rect in
/// Chrome, so the walk must reach it.
#[test]
fn the_walk_reaches_a_nested_inline() {
    let mut outer = inline_box(Rect::new(0.0, 0.0, 100.0, 20.0));
    let mut inner = inline_box(Rect::new(0.0, 0.0, 100.0, 20.0));
    inner.children.push(text_box(
        "wrapped",
        Rect::new(0.0, 0.0, 100.0, 60.0),
        &[(100.0, 0.0); 3],
    ));
    outer.children.push(inner);
    let u = outer
        .inline_fragment_union()
        .expect("nested wrap reaches the union");
    assert_eq!(u.height, 60.0);
}

/// THE RULE, not an example of it: paint and the export must agree about
/// where a fragment is because they call the same function, not because
/// two restatements of the rule happen to match today. Four mutation
/// sweeps in a row (09-12, 09-21, 09-23, 09-24) found survivors of
/// exactly this shape — a guard written against the example while the
/// rule stayed unasserted — and "two instruments restated the same rule
/// and one drifted" is the class that produced the phantom 400px defect.
///
/// So this asserts the display list against `text_line_fragments`
/// directly. It goes red if `render_text` stops calling `fragment_rect`
/// and open-codes the arithmetic again, even if the open-coded version is
/// correct on the day it is written.
#[test]
fn a_hidden_box_paints_nothing_of_its_own_but_a_visible_child_does() {
    // `visibility: hidden` had no field at all, so closed menus, dialogs
    // and skip links painted on nearly every real site.
    use rustkit_css::Visibility;
    let red = Color::new(255, 0, 0, 1.0);
    let blue = Color::new(0, 0, 255, 1.0);
    let block = |visibility: Visibility, bg: Color, y: f32| {
        let mut style = ComputedStyle::new();
        style.visibility = visibility;
        style.background_color = bg;
        let mut b = LayoutBox::new(BoxType::Block, style.clone());
        b.dimensions.content = Rect::new(0.0, y, 200.0, 20.0);
        let mut text = LayoutBox::new(BoxType::Text("menu".into()), ComputedStyle::inherit_from(&style));
        text.dimensions.content = Rect::new(0.0, y, 40.0, 20.0);
        b.children.push(text);
        b
    };
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.dimensions.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut hidden = block(Visibility::Hidden, red, 0.0);
    hidden.children.push(block(Visibility::Visible, blue, 40.0));
    root.children.push(hidden);
    root.children.push(block(Visibility::Collapse, red, 80.0));

    let list = DisplayList::build(&root);
    let fills: Vec<Color> = list
        .commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::SolidColor(color, _) => Some(*color),
            _ => None,
        })
        .collect();
    let texts: Vec<f32> = list
        .commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::Text { y, .. } => Some(*y),
            _ => None,
        })
        .collect();
    assert_eq!(fills, vec![blue], "only the visible child's background paints");
    assert_eq!(texts.len(), 1, "only the visible child's text paints: {texts:?}");
    // The child's run, at y 40 less a little half-leading (hidden: 0, collapse: 80).
    assert!((30.0..60.0).contains(&texts[0]), "{texts:?}");
}

#[test]
fn paint_seats_every_line_where_the_fragment_rule_puts_it() {
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.dimensions.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    // An EXPLICIT line-height, and a content height of exactly three of
    // them. The two sides get their line height from different places —
    // paint re-derives it from the style and the measured metrics, the
    // fragment list recovers it as `content.height / line_count` — and
    // they agree only because layout SETS the height to `line_count *
    // that same number`. A fixture whose height contradicts its style
    // would be asserting a coupling the engine does not have; one under
    // `LineHeight::Normal` would be asserting the seat's font metrics.
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(16.0);
    style.line_height = rustkit_css::LineHeight::Number(1.25);
    let mut text = LayoutBox::new(BoxType::Text("abc".into()), style);
    text.dimensions.content = Rect::new(10.0, 100.0, 90.0, 60.0);
    text.text_lines = Some(vec![
        TextLine {
            text: "one".into(),
            width: 50.0,
            x_offset: 40.0,
            justify_space: 0.0,
        },
        TextLine {
            text: "two".into(),
            width: 90.0,
            x_offset: 0.0,
            justify_space: 0.0,
        },
        TextLine {
            text: "three".into(),
            width: 70.0,
            x_offset: 20.0,
            justify_space: 0.0,
        },
    ]);
    let frags = text.text_line_fragments().expect("wrapped text has fragments");
    root.children.push(text);

    let list = DisplayList::build(&root);
    let seats: Vec<(f32, f32)> = list
        .commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::Text { x, y, .. } => Some((*x, *y)),
            _ => None,
        })
        .collect();
    assert_eq!(seats.len(), frags.len(), "one Text command per fragment");

    let xs: Vec<f32> = seats.iter().map(|(x, _)| *x).collect();
    assert_eq!(
        xs,
        frags.iter().map(|f| f.x).collect::<Vec<_>>(),
        "paint seated a line somewhere the fragment rule does not put it"
    );
    // The command`s y carries the half-leading, which is a paint concern
    // and not part of the fragment rect. The SPACING is the shared part.
    for i in 1..seats.len() {
        assert!(
            ((seats[i].1 - seats[i - 1].1) - (frags[i].y - frags[i - 1].y)).abs() < 0.001,
            "line {i} is {} below its predecessor, the rule says {}",
            seats[i].1 - seats[i - 1].1,
            frags[i].y - frags[i - 1].y
        );
    }
}

/// The behavioural guard above goes red when a restatement DRIFTS. It
/// stays green when a restatement is correct on the day it is written,
/// and that is the survivor 09-24's sweep found in the seat control
/// (probe M2 there: "import dropped, extraction restated CORRECTLY as a
/// local copy"). A correct copy is the state every drifted rule was in
/// once, so it is the thing to refuse, not the drift.
///
/// So: the paint path must CALL the shared rule, not agree with it.
#[test]
fn paint_calls_the_fragment_rule_rather_than_restating_it() {
    let src = include_str!("paint/text.rs");
    let start = src
        .find("fn render_text(&mut self, layout_box: &LayoutBox)")
        .expect("render_text moved or was renamed; this guard must follow it");
    // The per-line list is built near the top of render_text; bound the
    // search at the next item so an unrelated later call cannot satisfy
    // this.
    let body = &src[start..];
    let end = body[1..].find("\n    fn ").map(|i| i + 1).unwrap_or(body.len());
    assert!(
        body[..end].contains("fragment_rect("),
        "render_text no longer calls TextLine::fragment_rect — paint and \
         the layout export are back to two statements of one rule, which \
         is the class of drift that produced a phantom 400px defect"
    );
}

/// The union CONTAINS the box; it never shrinks it. The inline's own
/// border box carries padding and border that no text fragment knows
/// about, and a union that replaced rather than extended would drop them.
#[test]
fn the_union_never_shrinks_the_inlines_own_border_box() {
    let mut code = inline_box(Rect::new(20.0, 100.0, 100.0, 16.0));
    code.dimensions.padding.left = 20.0;
    code.dimensions.border.left = 4.0;
    code.children.push(text_box(
        "wrapped",
        Rect::new(20.0, 100.0, 100.0, 48.0),
        &[(100.0, 0.0); 3],
    ));
    let bb = code.dimensions.border_box();
    let u = code.inline_fragment_union().unwrap();
    assert_eq!(bb.x, -4.0);
    assert_eq!(u.x, bb.x, "the union dropped the inline's own left edge");
    assert_eq!(u.right(), 120.0);
    assert_eq!(u.height, 48.0);
}
