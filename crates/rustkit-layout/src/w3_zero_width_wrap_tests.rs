use super::*;
use rustkit_css::{Display, WhiteSpace, WordBreak};

fn text(t: &str, ws: WhiteSpace, wb: WordBreak) -> LayoutBox {
    let mut s = ComputedStyle::new();
    s.font_size = Length::Px(32.0);
    s.white_space = ws;
    s.word_break = wb;
    LayoutBox::new(BoxType::Text(t.to_string()), s)
}

/// `<div style="display:inline-block; width:0; font-size:32px">abc<span>xyz</span>def</div>`
/// with `div { white-space: DIV_WS; word-break: DIV_WB }` and
/// `span { white-space: SPAN_WS; word-break: SPAN_WB }` (text nodes carry
/// their parent's computed values, as the engine's cascade would set).
fn fixture(
    div_ws: WhiteSpace,
    div_wb: WordBreak,
    span_ws: WhiteSpace,
    span_wb: WordBreak,
) -> LayoutBox {
    let mut s = ComputedStyle::new();
    s.display = Display::InlineBlock;
    s.font_size = Length::Px(32.0);
    s.width = Length::Zero;
    s.white_space = div_ws;
    s.word_break = div_wb;
    let mut div = LayoutBox::new(BoxType::Block, s);
    div.children.push(text("abc", div_ws, div_wb));
    let mut ss = ComputedStyle::new();
    ss.display = Display::Inline;
    ss.font_size = Length::Px(32.0);
    ss.white_space = span_ws;
    ss.word_break = span_wb;
    let mut span = LayoutBox::new(BoxType::Inline, ss);
    span.children.push(text("xyz", span_ws, span_wb));
    div.children.push(span);
    div.children.push(text("def", div_ws, div_wb));
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 800.0, 0.0);
    div.layout(&cb);
    div
}

fn line_texts(b: &LayoutBox) -> Vec<String> {
    b.text_lines
        .as_ref()
        .map(|ls| ls.iter().map(|l| l.text.clone()).collect())
        .unwrap_or_default()
}

#[test]
fn wpt_break_boundary_2_chars_001_shape_is_seven_line_boxes() {
    // css-text-3 §5.1, 7th bullet: the white-space of the NEAREST COMMON
    // ANCESTOR of two characters governs the opportunity between them.
    // div (normal, break-all) governs a|b|c, c|x, z|d, d|e|f; the span
    // (pre) governs x|y|z. Ref: a / b / c / xyz / d / e / f.
    let div = fixture(
        WhiteSpace::Normal,
        WordBreak::BreakAll,
        WhiteSpace::Pre,
        WordBreak::BreakAll,
    );
    let lh = div.children[0].get_line_height();

    assert_eq!(
        line_texts(&div.children[0]),
        ["a", "b", "c"],
        "abc wraps per grapheme at width 0"
    );
    assert!(
        div.children[1].children[0].text_lines.is_none(),
        "xyz is one run: the span is white-space: pre"
    );
    // def starts on the span's line (offset past the cursor) with NO
    // room: an empty first line closes that line box, then d / e / f.
    let def = &div.children[2];
    assert_eq!(line_texts(def), ["", "d", "e", "f"]);
    assert!(
        (def.dimensions.content.y - 3.0 * lh).abs() < 0.01,
        "def's line 0 is the xyz line"
    );
    assert!(
        (div.dimensions.content.height - 7.0 * lh).abs() < 0.01,
        "seven line boxes, got {} line-heights",
        div.dimensions.content.height / lh
    );
}

#[test]
fn wpt_break_boundary_2_chars_002_inverse_stays_one_line() {
    // Inverse pair: break-all on the SPAN cannot create opportunities when
    // the NCA (div: pre / nowrap) disallows wrapping. One line: abcxyzdef.
    for div_ws in [WhiteSpace::Pre, WhiteSpace::Nowrap] {
        let div = fixture(div_ws, WordBreak::Normal, div_ws, WordBreak::BreakAll);
        let lh = div.children[0].get_line_height();
        assert!(
            div.children[0].text_lines.is_none(),
            "{div_ws:?}: abc must not wrap"
        );
        assert!(
            div.children[2].text_lines.is_none(),
            "{div_ws:?}: def must not wrap"
        );
        assert!(
            (div.dimensions.content.height - lh).abs() < 0.01,
            "{div_ws:?}: one line box, got {}",
            div.dimensions.content.height / lh
        );
    }
}

/// `<pre>` text: a preserved newline is a forced line break even though
/// soft wrapping is off and the run fits its container (css-text-3
/// §4.1.1). Before: the `white-space: pre` gate skipped the wrapper, so
/// six source lines were one line box.
#[test]
fn pre_text_breaks_at_preserved_newlines_without_soft_wrapping() {
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 800.0, 0.0);
    let src = "body {\n    font-family: Georgia;\n\n}";
    let mut b = text(src, WhiteSpace::Pre, WordBreak::Normal);
    b.layout_text(src.into(), &cb);
    let lh = b.get_line_height();
    assert_eq!(
        line_texts(&b),
        ["body {", "    font-family: Georgia;", "", "}"],
        "one line box per segment, blank line kept, indentation kept"
    );
    assert!(
        (b.dimensions.content.height - 4.0 * lh).abs() < 0.01,
        "four line boxes, got {}",
        b.dimensions.content.height / lh
    );

    // Soft wrapping stays OFF under pre: a segment wider than the
    // container is still one line (overflow), never re-broken.
    cb.content = Rect::new(0.0, 0.0, 40.0, 0.0);
    let mut narrow = text(src, WhiteSpace::Pre, WordBreak::Normal);
    narrow.layout_text(src.into(), &cb);
    assert_eq!(line_texts(&narrow).len(), 4, "pre never soft-wraps");

    // A trailing newline ends the last line; it is not a fifth line box.
    let mut trailing = text("a\nb\n", WhiteSpace::Pre, WordBreak::Normal);
    trailing.layout_text("a\nb\n".into(), &cb);
    assert_eq!(line_texts(&trailing), ["a", "b"]);
}

/// `<p style="width:300px"><span>long…</span></p>` and
/// `<pre><code>a\nb\nc</code></pre>`: the block must be as tall as the
/// inline's wrapped lines, and a following sibling starts below them.
/// Before n50 the line advanced by ONE line-height for any inline child,
/// whatever its text had wrapped to.
#[test]
fn a_block_grows_past_an_inline_childs_wrapped_lines() {
    let make = |ws: WhiteSpace, width: f32, run: &str| {
        let mut ps = ComputedStyle::new();
        ps.font_size = Length::Px(16.0);
        ps.white_space = ws;
        ps.width = Length::Px(width);
        let mut p = LayoutBox::new(BoxType::Block, ps);
        let mut ss = ComputedStyle::new();
        ss.display = Display::Inline;
        ss.font_size = Length::Px(16.0);
        ss.white_space = ws;
        let mut span = LayoutBox::new(BoxType::Inline, ss);
        span.children.push(text(run, ws, WordBreak::Normal));
        p.children.push(span);
        let mut after = ComputedStyle::new();
        after.font_size = Length::Px(16.0);
        let mut sibling = LayoutBox::new(BoxType::Block, after);
        sibling
            .children
            .push(text("after", WhiteSpace::Normal, WordBreak::Normal));
        let mut body = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        body.children.push(p);
        body.children.push(sibling);
        let mut cb = Dimensions::default();
        cb.content = Rect::new(0.0, 0.0, 800.0, 0.0);
        body.layout(&cb);
        body
    };
    let long = "The quick brown fox jumps over the lazy dog again and again \
                until the line has no choice but to wrap around";
    let body = make(WhiteSpace::Normal, 200.0, long);
    let (p, sib) = (&body.children[0], &body.children[1]);
    let n = p.children[0].children[0].text_lines.as_ref().unwrap().len();
    let lh = p.children[0].children[0].get_line_height();
    assert!(n > 1, "precondition: the span's text wrapped");
    assert!(
        (p.dimensions.content.height - n as f32 * lh).abs() < 0.01,
        "p must be {n} lines tall, got {}",
        p.dimensions.content.height / lh
    );
    assert!(
        sib.dimensions.content.y >= p.dimensions.content.y + p.dimensions.content.height - 0.01,
        "the sibling starts below the wrapped span"
    );

    let body = make(WhiteSpace::Pre, 800.0, "one\ntwo\nthree");
    let p = &body.children[0];
    let lh = p.children[0].children[0].get_line_height();
    assert!(
        (p.dimensions.content.height - 3.0 * lh).abs() < 0.01,
        "pre > code with three source lines is three lines tall, got {}",
        p.dimensions.content.height / lh
    );
}

/// pre-line / pre-wrap: a newline breaks the line even when the whole
/// run would have fit (the old "only wrap what overflows" test).
#[test]
fn pre_line_and_pre_wrap_break_at_newlines_when_the_run_fits() {
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 800.0, 0.0);
    for ws in [
        WhiteSpace::PreLine,
        WhiteSpace::PreWrap,
        WhiteSpace::BreakSpaces,
    ] {
        let mut b = text("one two\nthree", ws, WordBreak::Normal);
        b.layout_text("one two\nthree".into(), &cb);
        assert_eq!(line_texts(&b), ["one two", "three"], "{ws:?}");
    }
    // And a control: normal white-space text with no newline (the
    // engine has already collapsed them) still takes the old path.
    let mut normal = text("one two three", WhiteSpace::Normal, WordBreak::Normal);
    normal.layout_text("one two three".into(), &cb);
    assert!(normal.text_lines.is_none());
}

#[test]
fn a_bare_zero_container_width_is_still_the_intrinsic_guard() {
    // The block path must keep reading an UNQUALIFIED 0 as "no resolved
    // width yet": only the definite-zero flag unlocks wrapping. Both
    // arms on the same text so a regression in either direction reds.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 0.0, 0.0);
    let mut guarded = text("abc", WhiteSpace::Normal, WordBreak::BreakAll);
    guarded.layout_text("abc".into(), &cb);
    assert!(
        guarded.text_lines.is_none(),
        "bare 0 must not wrap (intrinsic pass)"
    );
    let mut definite = text("abc", WhiteSpace::Normal, WordBreak::BreakAll);
    definite.layout_text_with_zero_wrap("abc".into(), &cb, true);
    assert_eq!(line_texts(&definite), ["a", "b", "c"]);
}

/// n51: a text input's author padding composes with its content line
/// in EVERY absolute unit. The unit closure took px and em only, so
/// `padding: 1rem 1.5rem` (new_tab's search box, and most styled search
/// fields) read as no author padding and the control fell to the bare
/// 19px blob; Chrome builds 18 + 32 + 2 = 52.
#[test]
fn a_text_input_with_rem_padding_composes_it_into_its_height() {
    fn input(pad: Length) -> LayoutBox {
        let mut s = ComputedStyle::new();
        s.font_size = Length::Px(16.0);
        s.padding_top = pad.clone();
        s.padding_bottom = pad;
        s.border_top_width = Length::Px(1.0);
        s.border_bottom_width = Length::Px(1.0);
        LayoutBox::new(
            BoxType::FormControl(FormControlType::TextInput {
                value: String::new(),
                placeholder: String::new(),
                input_type: "text".to_string(),
                size: 20,
            }),
            s,
        )
    }
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 500.0, 0.0),
        ..Default::default()
    };
    let mut px = input(Length::Px(16.0));
    px.layout(&cb);
    let mut rem = input(Length::Rem(1.0));
    rem.layout(&cb);
    let want = px.dimensions.content.height;
    assert!(
        want > 40.0,
        "setup: px padding must compose (17 + 32 + 2 = 51), got {want}"
    );
    assert!(
        (rem.dimensions.content.height - want).abs() < 0.01,
        "1rem padding must size the control like 16px padding ({want}), got {} \
         (19 is the bare blob: the rem was dropped)",
        rem.dimensions.content.height
    );
}
