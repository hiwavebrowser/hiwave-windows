use super::*;
use rustkit_css::Color;

fn by_id<'a>(b: &'a LayoutBox, id: &str) -> Option<&'a LayoutBox> {
    if b.identity.as_ref().is_some_and(|i| i.selector == format!("#{id}")) {
        return Some(b);
    }
    b.children.iter().find_map(|c| by_id(c, id))
}

fn styled(css: &str, body: &str) -> LayoutBox {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let html = format!("<!doctype html><style>{css}</style><body>{body}</body>");
    let d = Document::parse_html(&html).expect("parse");
    e.build_layout_from_document(&d, &[])
}

#[test]
fn the_light_argument_is_used() {
    let r = |v: &str| resolve_light_dark(v.to_string());
    assert_eq!(r("light-dark(#0a66c2, #71b7fb)"), "#0a66c2");
    assert_eq!(r("1px solid light-dark(rgb(1, 2, 3), red)"), "1px solid rgb(1, 2, 3)");
    assert_eq!(r("light-dark(light-dark(red, blue), green)"), "red");
    assert_eq!(
        r("0 0 1px light-dark(red, blue), 0 0 2px light-dark(lime, blue)"),
        "0 0 1px red, 0 0 2px lime"
    );
    // Not exactly two arguments: invalid, left for the property parser to drop.
    assert_eq!(r("light-dark(red)"), "light-dark(red)");
    assert_eq!(r("light-dark(red, blue, lime)"), "light-dark(red, blue, lime)");
    assert_eq!(r("my-light-dark(red, blue)"), "my-light-dark(red, blue)");
    assert_eq!(r("#fff"), "#fff");
}

#[test]
fn a_light_dark_custom_property_colours_text_background_and_border() {
    let root = styled(
        concat!(
            ":root{--l:#0a66c2;--d:#71b7fb;--fg:light-dark(var(--l),var(--d));",
            "--bg:light-dark(rgb(1,2,3),black)}",
            "#a{color:var(--fg);background:var(--bg);border:2px solid var(--fg)}",
        ),
        "<p id=a>x</p>",
    );
    let a = by_id(&root, "a").expect("#a");
    let blue = Color::from_rgb(0x0a, 0x66, 0xc2);
    assert_eq!(a.style.color, blue);
    assert_eq!(a.style.background_color, Color::from_rgb(1, 2, 3));
    assert_eq!(a.style.border_top_color, blue);
}

#[test]
fn a_literal_light_dark_applies_in_sheets_and_inline_styles() {
    let root = styled(
        "#a{color:light-dark(rgb(0,128,0),red)}",
        "<p id=a>x</p><p id=b style=\"color:light-dark(rgb(0,0,255),red)\">y</p>",
    );
    assert_eq!(by_id(&root, "a").expect("#a").style.color, Color::from_rgb(0, 128, 0));
    assert_eq!(by_id(&root, "b").expect("#b").style.color, Color::from_rgb(0, 0, 255));
}
