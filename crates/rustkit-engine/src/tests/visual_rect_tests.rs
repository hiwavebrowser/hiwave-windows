use super::*;

// ---------------------------------------------------------------
// The visual rect, for the geometry oracle's join.
//
// CSS transforms do not change layout, but `getBoundingClientRect()` — the
// whole of Chrome's committed baseline — is POST-transform. Exporting only
// the layout rect made the oracle report the renderer's own translate as a
// layout defect: sticky-scroll's `.overflow-content`
// (`translate(-50%, -50%)`) read 139.53px out of place while its layout
// position was correct, and correcting that position made the reported
// delta LARGER.
// ---------------------------------------------------------------

fn boxed(x: f32, y: f32, w: f32, h: f32, style: rustkit_css::ComputedStyle) -> LayoutBox {
    let mut b = LayoutBox::new(BoxType::Block, style);
    b.dimensions.content = rustkit_layout::Rect::new(x, y, w, h);
    b
}

fn visual(value: &serde_json::Value) -> Option<(f32, f32, f32, f32)> {
    let v = value.get("visual_border_box")?;
    Some((
        v["x"].as_f64()? as f32,
        v["y"].as_f64()? as f32,
        v["width"].as_f64()? as f32,
        v["height"].as_f64()? as f32,
    ))
}

/// T-RED. Without the visual rect the oracle scores 987.97 against
/// Chrome's 837.97 and calls a correctly-placed box 150px wrong.
#[test]
fn a_translated_box_exports_the_rect_chrome_measures() {
    let mut style = rustkit_css::ComputedStyle::new();
    style.transform = rustkit_css::TransformList {
        ops: vec![rustkit_css::TransformOp::Translate(
            rustkit_css::Length::Percent(-50.0),
            rustkit_css::Length::Percent(-50.0),
        )],
    };
    let json = layout_box_to_json(&boxed(987.96875, 1201.25, 300.0, 300.0, style));
    let (x, y, w, h) = visual(&json).expect("a transformed box must export a visual rect");
    assert!(
        (x - 837.96875).abs() < 0.01 && (y - 1051.25).abs() < 0.01,
        "translate(-50%,-50%) must move the visual rect by half the box: got ({x}, {y})"
    );
    assert!(
        (w - 300.0).abs() < 0.01 && (h - 300.0).abs() < 0.01,
        "a pure translate must not resize: got {w}x{h}"
    );
    let bb = &json["border_box"];
    assert!(
        (bb["x"].as_f64().unwrap() - 987.96875).abs() < 0.01,
        "border_box must stay the LAYOUT rect — Gate B's attributable join \
         and the scroll-extent readers want that box"
    );
}

/// The field exists only where a transform is actually in effect. An
/// untransformed box has no second rect to disagree about, and emitting
/// one everywhere would double the size of every dump.
#[test]
fn an_untransformed_box_exports_no_visual_rect() {
    let json = layout_box_to_json(&boxed(
        10.0,
        20.0,
        30.0,
        40.0,
        rustkit_css::ComputedStyle::new(),
    ));
    assert!(
        visual(&json).is_none(),
        "no transform means the layout rect IS the visual rect"
    );
}

/// A transform applies to the whole subtree, so a child of a transformed
/// box is displaced even with no transform of its own. Chrome's rect for
/// that child is displaced too.
#[test]
fn a_child_inherits_its_ancestors_transform() {
    let mut style = rustkit_css::ComputedStyle::new();
    style.transform = rustkit_css::TransformList {
        ops: vec![rustkit_css::TransformOp::TranslateX(rustkit_css::Length::Px(100.0))],
    };
    let mut parent = boxed(0.0, 0.0, 200.0, 200.0, style);
    parent.children.push(boxed(
        10.0,
        10.0,
        20.0,
        20.0,
        rustkit_css::ComputedStyle::new(),
    ));
    let json = layout_box_to_json(&parent);
    let (cx, _, _, _) = visual(&json["children"][0])
        .expect("a child under a transform must export a visual rect");
    assert!(
        (cx - 110.0).abs() < 0.01,
        "the child must carry its ancestor's +100 translate: got {cx}"
    );
}

/// A scale is measured about `transform-origin`, which defaults to the
/// box's centre — the same origin the painter uses. Getting the origin
/// wrong moves the box while leaving its size right, which is exactly the
/// error a size-only assertion cannot see.
#[test]
fn a_scale_is_taken_about_the_transform_origin() {
    let mut style = rustkit_css::ComputedStyle::new();
    style.transform = rustkit_css::TransformList {
        ops: vec![rustkit_css::TransformOp::Scale(2.0, 2.0)],
    };
    let json = layout_box_to_json(&boxed(100.0, 100.0, 50.0, 50.0, style));
    let (x, y, w, h) = visual(&json).expect("a scaled box must export a visual rect");
    assert!(
        (w - 100.0).abs() < 0.01 && (h - 100.0).abs() < 0.01,
        "scale(2) must double the box: got {w}x{h}"
    );
    assert!(
        (x - 75.0).abs() < 0.01 && (y - 75.0).abs() < 0.01,
        "scaling about the centre grows the box both ways: expected \
         (75, 75), got ({x}, {y})"
    );
}

/// The bound is taken from all FOUR corners, and rotation is the only
/// thing that says so. Under translate and scale the two ends of one
/// diagonal already span the box, so a two-corner bound stays right by
/// accident on every other test in this module — it was the survivor of
/// this port's mutation sweep.
///
/// A 100x40 box turned 45deg about its centre bounds to 98.99 square:
/// `(100 + 40) / sqrt(2)`. Read from the main diagonal alone the width
/// comes out 42.43, so the width assertion is the one doing the work.
/// 90deg would NOT catch it — a quarter turn maps the rect back onto an
/// axis-aligned rect, and then either diagonal spans it.
#[test]
fn a_rotated_box_is_bounded_by_all_four_corners() {
    let mut style = rustkit_css::ComputedStyle::new();
    style.transform = rustkit_css::TransformList {
        ops: vec![rustkit_css::TransformOp::Rotate(45.0)],
    };
    let json = layout_box_to_json(&boxed(100.0, 100.0, 100.0, 40.0, style));
    let (x, y, w, h) = visual(&json).expect("a rotated box must export a visual rect");
    assert!(
        (w - 98.9949).abs() < 0.01 && (h - 98.9949).abs() < 0.01,
        "a 45deg turn bounds a 100x40 box to 98.99 square, not to one of \
         its diagonals: got {w}x{h}"
    );
    assert!(
        (x - 100.5025).abs() < 0.01 && (y - 70.5025).abs() < 0.01,
        "the bound stays centred on the box's centre (150, 120): expected \
         (100.50, 70.50), got ({x}, {y})"
    );
}

// ---- the wrapped-inline fragment union ----

fn union(value: &serde_json::Value) -> Option<(f32, f32, f32, f32)> {
    let v = value.get("fragment_union_border_box")?;
    Some((
        v["x"].as_f64()? as f32,
        v["y"].as_f64()? as f32,
        v["width"].as_f64()? as f32,
        v["height"].as_f64()? as f32,
    ))
}

/// `element_height` is the inline's own content area, which is NOT the
/// line height: the text child's line boxes start a half-leading above
/// the element, exactly as they do on the real
/// `article-typography`/`settings` elements.
fn wrapped_inline(
    lines: usize,
    element_height: f32,
    line_height: f32,
    width: f32,
) -> LayoutBox {
    let mut inline = LayoutBox::new(BoxType::Inline, rustkit_css::ComputedStyle::new());
    inline.dimensions.content = rustkit_layout::Rect::new(24.0, 100.0, width, element_height);
    let mut text = LayoutBox::new(
        BoxType::Text("fn main".into()),
        rustkit_css::ComputedStyle::new(),
    );
    let half_leading = (line_height - element_height) / 2.0;
    text.dimensions.content = rustkit_layout::Rect::new(
        24.0,
        100.0 - half_leading,
        width,
        line_height * lines as f32,
    );
    text.text_lines = Some(
        (0..lines)
            .map(|_| rustkit_layout::TextLine {
                text: "fn main".into(),
                width,
                x_offset: 0.0,
                justify_space: 0.0,
            })
            .collect(),
    );
    inline.children.push(text);
    inline
}

/// T-RED. `article-typography`'s `pre > code` exports a 16.32px box
/// against Chrome's 148.38 while its text occupies 152.06 — the board's
/// top-ranked geometry defect, on content that is in the right place.
/// Without this rect the oracle has no way to see that.
#[test]
fn a_wrapped_inline_exports_the_rect_chrome_measures() {
    // article-typography's `pre > code`: a 16.32 element on 25.343px
    // lines, six of them. 16.32 + 5 * 25.343 = 143.04.
    let json = layout_box_to_json(&wrapped_inline(6, 16.32, 25.343, 253.44));
    let (_, y, _, h) = union(&json).expect("a wrapped inline must export its union");
    assert_eq!(
        y, 100.0,
        "the union must start at the element, not at the line box above it"
    );
    assert!(
        (h - 143.04).abs() < 0.01,
        "union height {h} is not six of this element's fragments"
    );
    assert!(
        (json["border_box"]["height"].as_f64().unwrap() - 16.32).abs() < 0.01,
        "border_box must stay the LAYOUT rect — Gate B's attributable \
         join and the scroll-extent readers want that box"
    );
}

/// The second rect exists only where the two quantities differ. An inline
/// with one fragment that exported a union would give every consumer a
/// second rect to disagree about for no gain, and would make the
/// oracle's fallback path dead code that nothing exercises.
#[test]
fn an_unwrapped_inline_exports_no_second_rect() {
    let mut inline = LayoutBox::new(BoxType::Inline, rustkit_css::ComputedStyle::new());
    inline.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 60.0, 18.13);
    let mut text = LayoutBox::new(
        BoxType::Text("hi".into()),
        rustkit_css::ComputedStyle::new(),
    );
    // A single-line inline's text child IS a line box and is routinely
    // TALLER than the inline's content area (`about`'s `span.highlight`:
    // 18.13 against 28.16). That is leading, not a fragment.
    text.dimensions.content = rustkit_layout::Rect::new(0.0, 0.0, 60.0, 28.16);
    inline.children.push(text);
    let json = layout_box_to_json(&inline);
    assert!(
        json.get("fragment_union_border_box").is_none(),
        "a one-fragment inline exported a union: {json}"
    );
}

/// Both corrections answer "which quantity is Chrome's rect". Applying the
/// transform to the PRE-correction box would emit a visual rect that is
/// right about the translate and wrong about the fragments, and the gate
/// prefers the visual rect — so the union would be silently discarded on
/// exactly the boxes that need both.
#[test]
fn a_transformed_wrapped_inline_transforms_its_union() {
    let mut inline = wrapped_inline(3, 20.0, 20.0, 400.0);
    inline.style.transform = rustkit_css::TransformList {
        ops: vec![rustkit_css::TransformOp::Translate(
            rustkit_css::Length::Px(10.0),
            rustkit_css::Length::Px(5.0),
        )],
    };
    let json = layout_box_to_json(&inline);
    let (x, y, _, h) = visual(&json).expect("transformed box exports a visual rect");
    assert_eq!((x, y), (34.0, 105.0));
    assert_eq!(
        h, 60.0,
        "the visual rect was taken from the one-fragment box, not the union"
    );
}
