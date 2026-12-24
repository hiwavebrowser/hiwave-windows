//! Exercise author and inline declaration order directly, without a GPU or JS.

use super::*;
use rustkit_css::{FontWeight, Length};

fn cascade(css: &str, inline: &str, parent: &ComputedStyle) -> ComputedStyle {
    let mut attrs = rustkit_dom::AttrMap::new();
    if !inline.is_empty() {
        attrs.insert("style".to_owned(), inline.to_owned());
    }
    let sheet = Stylesheet::parse(css).expect("css");
    let layout = layout_ctx::LayoutCtx::default();
    let mut style = layout.compute_style_for_element(
        "div",
        &attrs,
        &[sheet],
        &HashMap::new(),
        &[],
        &[],
        SiblingContext::SOLE,
        Some(parent),
    );
    layout.resolve_computed_values(&mut style, Some(parent));
    style
}

#[test]
fn ch_obeys_physical_and_logical_winners_across_importance_passes() {
    let parent = ComputedStyle::new();
    let style = cascade(
        "div { inline-size:42px !important; margin:1ch; padding:2px !important }",
        "width:10ch; margin-left:3px !important; padding-inline-start:1ch",
        &parent,
    );
    assert_eq!(style.width, Length::Px(42.0));
    assert_eq!(style.margin_left, Length::Px(3.0));
    assert_eq!(style.margin_right, Length::Px(ch_advance_px(&style)));
    assert_eq!(style.padding_left, Length::Px(2.0));
}

#[test]
fn missing_var_unsets_an_earlier_ch_length_in_a_rule_or_inline() {
    let parent = ComputedStyle::new();
    for (sheet, inline) in [
        ("div { width:10ch; width:var(--missing) }", ""),
        ("div { width:10ch }", "width:var(--missing)"),
        ("div { width:var(--missing) !important }", "width:10ch"),
    ] {
        assert_eq!(cascade(sheet, inline, &parent).width, Length::Auto);
    }
}

#[test]
fn ch_uses_the_final_font_including_late_variables_and_shorthands() {
    let parent = ComputedStyle::new();
    let style = cascade(
        "div { width:var(--w); font-size:var(--size) !important }",
        "height:1ch; font:italic bold 12px monospace; --size:32px; --w:3ch",
        &parent,
    );
    assert_eq!(style.font_size, Length::Px(32.0));
    let advance = ch_advance_px(&style);
    assert_eq!(style.width, Length::Px(3.0 * advance));
    assert_eq!(style.height, Length::Px(advance));
}

#[test]
fn ch_fallback_uses_the_computed_font_after_layer_rollback() {
    let parent = ComputedStyle::new();
    let style = cascade(
        "@layer base, over;
         @layer base { div { font-size:150%; } }
         @layer over { div { font-size:80px; font-size:revert-layer; } }",
        "width:var(--missing, 2ch); font-family:monospace",
        &parent,
    );
    assert_eq!(style.width, Length::Px(2.0 * ch_advance_px(&style)));
    assert_ne!(style.font_size, Length::Px(80.0));
}

#[test]
fn ch_font_size_uses_the_parent_but_width_uses_the_child() {
    let mut parent = ComputedStyle::new();
    parent.set_font_size_length(Length::Px(24.0));
    let style = cascade(
        "div { width:2ch; font-size:10px }",
        "font-size:4ch",
        &parent,
    );
    assert_eq!(style.font_size, Length::Px(4.0 * ch_advance_px(&parent)));
    assert_eq!(style.width, Length::Px(2.0 * ch_advance_px(&style)));
}

#[test]
fn relative_weights_always_start_from_the_parent() {
    for (base, sheet, inline, expected) in [
        (400, "div { font-weight:100; font-weight:bolder }", "", 700),
        (400, "div { font-weight:bolder }", "font-weight:bolder", 700),
        (
            400,
            "div { font-weight:lighter !important }",
            "font-weight:900",
            100,
        ),
        (
            700,
            "div { font-weight:100 }",
            "font:bolder 16px serif",
            900,
        ),
        (
            700,
            "div { font-weight:900 }",
            "font:lighter 16px serif",
            400,
        ),
        (700, "div { font-weight:100 }", "font-weight:unset", 700),
    ] {
        let mut parent = ComputedStyle::new();
        parent.font_weight = FontWeight(base);
        let style = cascade(sheet, inline, &parent);
        assert_eq!(style.font_weight, FontWeight(expected), "{sheet} {inline}");
    }
}
