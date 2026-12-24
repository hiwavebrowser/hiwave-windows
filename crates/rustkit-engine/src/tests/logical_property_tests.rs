use super::*;
use rustkit_layout::{Dimensions, Rect};

fn laid_out(html: &str) -> LayoutBox {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let d = Document::parse_html(html).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    // Height 0, as the engine lays out the root: a block's containing
    // block height is the flow cursor.
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 0.0),
        ..Default::default()
    };
    root.layout(&cb);
    root
}

fn by_id<'a>(b: &'a LayoutBox, id: &str) -> Option<&'a LayoutBox> {
    if b.identity.as_ref().is_some_and(|i| i.selector == format!("#{id}")) {
        return Some(b);
    }
    b.children.iter().find_map(|c| by_id(c, id))
}

#[test]
fn logical_margin_padding_and_inset_map_to_physical_sides() {
    let root = laid_out(concat!(
        r#"<body style="margin:0"><div style="width:400px">"#,
        r#"<div id="c" style="width:100px;height:10px;margin-inline:auto;padding-block:5px 7px"></div>"#,
        r#"<div id="s" style="width:100px;height:10px;margin-inline-start:20px;padding-inline:3px 4px"></div>"#,
        r#"<div id="b" style="height:10px;margin-block:6px 0"></div>"#,
        r#"</div></body>"#,
    ));
    let c = by_id(&root, "c").expect("#c");
    assert_eq!(c.dimensions.border_box().x, 150.0, "margin-inline:auto centres");
    assert_eq!((c.dimensions.padding.top, c.dimensions.padding.bottom), (5.0, 7.0));
    let s = by_id(&root, "s").expect("#s");
    assert_eq!(s.dimensions.margin.left, 20.0, "margin-inline-start is margin-left");
    assert_eq!((s.dimensions.padding.left, s.dimensions.padding.right), (3.0, 4.0));
    let b = by_id(&root, "b").expect("#b");
    assert_eq!((b.dimensions.margin.top, b.dimensions.margin.bottom), (6.0, 0.0));

    let e = Engine::new(EngineConfig::default()).expect("engine");
    let mut style = ComputedStyle::new();
    e.lctx.apply_style_property(&mut style, "inset-inline", "1px 2px");
    e.lctx.apply_style_property(&mut style, "inset-block-start", "3px");
    assert_eq!(style.left, Some(rustkit_css::Length::Px(1.0)));
    assert_eq!(style.right, Some(rustkit_css::Length::Px(2.0)));
    assert_eq!(style.top, Some(rustkit_css::Length::Px(3.0)));
    // Three values is not a valid two-value shorthand: ignored.
    e.lctx.apply_style_property(&mut style, "margin-inline", "1px 2px 3px");
    assert_eq!(style.margin_left, ComputedStyle::new().margin_left);

    // A single calc() with internal spaces is one value, not three.
    // Before #403's top-level split, `calc(1px + 2px)` was dropped.
    let mut calc_style = ComputedStyle::new();
    e.lctx.apply_style_property(&mut calc_style, "margin-inline", "calc(1px + 2px)");
    assert_eq!(
        calc_style.margin_left,
        rustkit_css::Length::Px(3.0),
        "margin-inline: calc(1px + 2px) must apply to both sides"
    );
    assert_eq!(calc_style.margin_right, rustkit_css::Length::Px(3.0));
    e.lctx.apply_style_property(
        &mut calc_style,
        "padding-inline",
        "calc(1px + 2px) calc(3px + 4px)",
    );
    assert_eq!(calc_style.padding_left, rustkit_css::Length::Px(3.0));
    assert_eq!(calc_style.padding_right, rustkit_css::Length::Px(7.0));
}

/// Pair shorthands split only at whitespace outside parentheses, so a
/// function argument list never becomes extra shorthand values.
#[test]
fn split_top_level_whitespace_keeps_parenthesized_values_whole() {
    assert_eq!(
        split_top_level_whitespace("calc(1px + 2px)"),
        ["calc(1px + 2px)"]
    );
    assert_eq!(
        split_top_level_whitespace("rgb(1, 2, 3) rgba(0, 0, 0, 0.5)"),
        ["rgb(1, 2, 3)", "rgba(0, 0, 0, 0.5)"]
    );
    assert_eq!(split_top_level_whitespace("1px 2px"), ["1px", "2px"]);
    assert_eq!(
        split_top_level_whitespace("  1px   calc(2px + 3px)  "),
        ["1px", "calc(2px + 3px)"]
    );
    assert!(split_top_level_whitespace("   ").is_empty());
}

/// The flow-relative border properties had no arms, so a box styled
/// with `border-inline-*` / `border-block-*` (what StyleX and Tailwind
/// v4 emit) lost those sides: facebook's login inputs painted a top and
/// a bottom border and no left or right one.
#[test]
fn logical_border_properties_map_to_physical_sides() {
    use rustkit_css::{BorderStyle, Color, Length};
    let root = laid_out(concat!(
        r#"<body style="margin:0"><div style="width:400px">"#,
        r#"<div id="w" style="height:10px;border-style:solid;border-width:0;border-inline-width:2px 5px;border-block-end-width:7px"></div>"#,
        r#"<div id="s" style="height:10px;border-inline-start:3px solid red;border-block:4px solid rgb(1, 2, 3)"></div>"#,
        r#"<div id="i" style="height:10px;border-inline:6px solid blue"></div>"#,
        r#"</div></body>"#,
    ));
    let border = |id: &str| {
        let b = by_id(&root, id).unwrap_or_else(|| panic!("#{id}"));
        let e = &b.dimensions.border;
        (e.top, e.right, e.bottom, e.left)
    };
    assert_eq!(border("w"), (0.0, 5.0, 7.0, 2.0), "inline-width is `start end`");
    assert_eq!(border("s"), (4.0, 0.0, 4.0, 3.0), "inline-start is left; block is top and bottom");
    assert_eq!(border("i"), (0.0, 6.0, 0.0, 6.0), "inline is left and right");
    let s = &by_id(&root, "s").expect("#s").style;
    assert_eq!(s.border_left_color, Color::from_rgb(255, 0, 0));
    assert_eq!(s.border_top_color, Color::from_rgb(1, 2, 3), "a colour with spaces stays one value");
    assert_eq!(s.border_bottom_color, Color::from_rgb(1, 2, 3));

    let e = Engine::new(EngineConfig::default()).expect("engine");
    let mut style = ComputedStyle::new();
    e.lctx.apply_style_property(&mut style, "border-inline-end-style", "dashed");
    e.lctx.apply_style_property(&mut style, "border-block-start-style", "solid");
    assert_eq!(style.border_right_style, BorderStyle::Dashed);
    assert_eq!(style.border_top_style, BorderStyle::Solid);
    e.lctx.apply_style_property(&mut style, "border-inline-style", "dotted solid");
    assert_eq!((style.border_left_style, style.border_right_style), (BorderStyle::Dotted, BorderStyle::Solid));
    e.lctx.apply_style_property(&mut style, "border-inline-end-width", "9px");
    e.lctx.apply_style_property(&mut style, "border-block-start-width", "8px");
    assert_eq!(style.border_right_width, Length::Px(9.0));
    assert_eq!(style.border_top_width, Length::Px(8.0));
    // Each colour may contain spaces: split at the top level only.
    e.lctx.apply_style_property(&mut style, "border-inline-color", "rgb(10, 20, 30) rgba(0, 0, 0, 0.5)");
    assert_eq!(style.border_left_color, Color::from_rgb(10, 20, 30));
    assert_eq!(style.border_right_color.a, 0.5);
    e.lctx.apply_style_property(&mut style, "border-block-color", "rgb(4, 5, 6)");
    assert_eq!(style.border_top_color, Color::from_rgb(4, 5, 6));
    assert_eq!(style.border_bottom_color, Color::from_rgb(4, 5, 6));
    e.lctx.apply_style_property(&mut style, "border-block-end-color", "rgb(7, 8, 9)");
    assert_eq!(style.border_bottom_color, Color::from_rgb(7, 8, 9));
}
