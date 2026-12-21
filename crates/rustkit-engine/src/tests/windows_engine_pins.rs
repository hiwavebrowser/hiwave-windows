use super::*;
use rustkit_layout::{Dimensions, DisplayList, Rect};

fn engine() -> Engine {
    Engine::new(EngineConfig::default()).expect("engine")
}

/// Render one document (800x600 containing block) to a display-list
/// description, one command per line.
fn dl(e: &Engine, html: &str) -> String {
    let d = Document::parse_html(html).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    root.layout(&cb);
    DisplayList::build(&root)
        .commands
        .iter()
        .map(|c| format!("{c:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn rounded_rect_count(e: &Engine, style_decls: &str) -> usize {
    let html = format!(
        r#"<!DOCTYPE html><html><body><div style="width:80px;height:40px;background-color:#3366cc;font-size:10px;{style_decls}">x</div></body></html>"#
    );
    dl(e, &html)
        .lines()
        .filter(|c| c.starts_with("RoundedRect"))
        .count()
}

fn anc(tag: &str, class: &str) -> Ancestor {
    let classes = if class.is_empty() { vec![] } else { vec![class.to_string()] };
    Rc::new((tag.to_string(), classes, None, None))
}

// ── border-radius reaches paint (#75) ──

#[test]
fn a_radius_declaration_reaches_paint_through_the_engine() {
    let e = engine();
    assert_eq!(rounded_rect_count(&e, "border-radius:12px"), 1);
}

/// `border-radius: 5px 10px` is the CSS 1-4 value fill-in form. The
/// Windows tree implemented the fill-in rules first (#75); this tree
/// gained them in #229. Pinned on both so nobody regresses either.
#[test]
fn the_multi_value_shorthand_rounds() {
    let e = engine();
    assert_eq!(rounded_rect_count(&e, "border-radius:5px 10px"), 1);
    assert_eq!(rounded_rect_count(&e, "border-radius:5px 10px 15px"), 1);
    assert_eq!(rounded_rect_count(&e, "border-radius:5px 10px 15px 20px"), 1);
}

/// Relative units survive the cascade to the paint boundary.
#[test]
fn a_relative_radius_survives_to_paint() {
    let e = engine();
    assert_eq!(rounded_rect_count(&e, "border-radius:1em"), 1);
    assert_eq!(rounded_rect_count(&e, "border-radius:1rem"), 1);
}

/// The radius of the one rounded rect a 200x100 box with `style_decls`
/// paints, as the display list prints it.
fn painted_radius(e: &Engine, style_decls: &str) -> String {
    let html = format!(
        r#"<!DOCTYPE html><html><body><div style="width:200px;height:100px;background-color:#3366cc;font-size:10px;{style_decls}"></div></body></html>"#
    );
    let list = dl(e, &html);
    let line = list
        .lines()
        .find(|c| c.starts_with("RoundedRect"))
        .unwrap_or_else(|| panic!("no RoundedRect for `{style_decls}`:\n{list}"));
    line[line.find("radius:").expect("radius field")..].to_string()
}

/// `h / v` reaches paint as an ellipse per corner. This used to keep the
/// horizontal half and paint a 10px circle.
#[test]
fn an_elliptical_radius_reaches_paint_with_both_axes() {
    let e = engine();
    assert_eq!(rounded_rect_count(&e, "border-radius:10px / 20px"), 1);
    let radius = painted_radius(&e, "border-radius:10px / 20px");
    assert_eq!(
        radius.matches("CornerRadius { h: 10.0, v: 20.0 }").count(),
        4,
        "{radius}"
    );
}

/// A longhand with two values is one corner's horizontal then vertical
/// radius; the whole declaration used to be dropped.
#[test]
fn a_two_value_corner_longhand_rounds_that_corner() {
    let e = engine();
    let radius = painted_radius(&e, "border-top-left-radius:30px 15px");
    assert!(
        radius.contains("top_left: CornerRadius { h: 30.0, v: 15.0 }"),
        "{radius}"
    );
    assert!(
        radius.contains("top_right: CornerRadius { h: 0.0, v: 0.0 }"),
        "{radius}"
    );
}

/// The flow-relative longhands land on the physical corners of an
/// ltr horizontal box.
#[test]
fn a_logical_corner_longhand_rounds_its_physical_corner() {
    let e = engine();
    let radius = painted_radius(&e, "border-end-end-radius:12px");
    assert!(
        radius.contains("bottom_right: CornerRadius { h: 12.0, v: 12.0 }"),
        "{radius}"
    );
    let radius = painted_radius(&e, "border-start-end-radius:12px");
    assert!(
        radius.contains("top_right: CornerRadius { h: 12.0, v: 12.0 }"),
        "{radius}"
    );
}

/// A percentage is of the width for the horizontal radius and of the
/// height for the vertical one: `50%` on 200x100 is a 100x50 ellipse,
/// not a 50px pill end.
#[test]
fn a_percentage_radius_resolves_per_axis() {
    let e = engine();
    let radius = painted_radius(&e, "border-radius:50%");
    assert_eq!(
        radius.matches("CornerRadius { h: 100.0, v: 50.0 }").count(),
        4,
        "{radius}"
    );
    let radius = painted_radius(&e, "border-radius:10% / 25%");
    assert_eq!(
        radius.matches("CornerRadius { h: 20.0, v: 25.0 }").count(),
        4,
        "{radius}"
    );
}

/// Radii that overlap are all scaled by one factor (CSS Backgrounds 3
/// §5.5), so corners keep their proportions. Two 150px-wide top corners
/// on a 200px-wide box scale by 200/300, both axes; they are not each
/// cut to half the shorter side.
#[test]
fn overlapping_radii_are_reduced_by_one_factor() {
    let e = engine();
    let radius = painted_radius(
        &e,
        "border-radius:150px 150px 30px 30px / 60px 60px 15px 15px",
    );
    assert!(
        radius.contains("top_left: CornerRadius { h: 100.0, v: 40.0 }"),
        "{radius}"
    );
    assert!(
        radius.contains("bottom_left: CornerRadius { h: 20.0, v: 10.0 }"),
        "{radius}"
    );

    // Top-only radii as tall as the box stay whole: nothing on the left
    // or right side overlaps them.
    let radius = painted_radius(&e, "border-radius:100px 100px 0 0");
    assert!(
        radius.contains("top_left: CornerRadius { h: 100.0, v: 100.0 }"),
        "{radius}"
    );

    // The pill: a huge radius is half the shorter side.
    let radius = painted_radius(&e, "border-radius:9999px");
    assert_eq!(
        radius.matches("CornerRadius { h: 50.0, v: 50.0 }").count(),
        4,
        "{radius}"
    );
}

// ── box-shadow paint order (#74) ──

#[test]
fn a_shadowed_box_paints_differently_from_an_unshadowed_one() {
    let e = engine();
    let plain = dl(&e, "<html><body><div style=\"width:100px;height:50px;background-color:#fff\"></div></body></html>");
    let shadowed = dl(&e, "<html><body><div style=\"width:100px;height:50px;background-color:#fff;\
                       box-shadow: 4px 4px 0 #000\"></div></body></html>");
    assert_ne!(
        plain, shadowed,
        "a box-shadow must change what is painted; if these match the \
         shadow is parsed and never drawn"
    );
    assert!(
        shadowed.contains("BoxShadow"),
        "expected a BoxShadow command in the display list, got:\n{shadowed}"
    );
}

/// `border-radius` on the `<img>` itself rounds the image: replaced
/// content is trimmed to the content edge curve (CSS Backgrounds 3
/// §5.3). Only the image's (empty) background was rounded before.
#[test]
fn a_rounded_img_clips_its_image_to_the_content_edge_curve() {
    const GIF: &str = "data:image/gif;base64,R0lGODlhAQABAAAAACw=";
    let e = engine();
    let commands_for = |style: &str| {
        dl(&e, &format!(
            r#"<!DOCTYPE html><html><body><img src="{GIF}" style="display:block;width:100px;height:60px;{style}"></body></html>"#
        ))
    };

    // The clip opens just before the image and closes just after it.
    let list = commands_for("border-radius:50%");
    let lines: Vec<&str> = list.lines().collect();
    let image_at = lines
        .iter()
        .position(|c| c.starts_with("Image"))
        .unwrap_or_else(|| panic!("no Image command:\n{list}"));
    let clip = lines[image_at - 1];
    assert!(clip.starts_with("PushClipRounded"), "before the image: {clip}");
    assert!(clip.contains("width: 100.0, height: 60.0"), "{clip}");
    assert_eq!(
        clip.matches("CornerRadius { h: 50.0, v: 30.0 }").count(),
        4,
        "{clip}"
    );
    assert!(lines[image_at + 1].starts_with("PopClip"), "after the image: {}", lines[image_at + 1]);

    // Border and padding move the curve in: 30px less 5px + 5px.
    let list = commands_for("border-radius:30px;border:5px solid #000;padding:5px");
    let clip = list
        .lines()
        .find(|c| c.starts_with("PushClipRounded"))
        .unwrap_or_else(|| panic!("no rounded clip:\n{list}"));
    assert_eq!(
        clip.matches("CornerRadius { h: 20.0, v: 20.0 }").count(),
        4,
        "{clip}"
    );

    // A radius the border and padding swallow, or none at all: no clip.
    for style in ["border-radius:8px;border:5px solid #000;padding:5px", ""] {
        let list = commands_for(style);
        assert!(list.lines().any(|c| c.starts_with("Image")), "{list}");
        assert!(!list.contains("PushClipRounded"), "`{style}`:\n{list}");
    }
}

/// The shadow of a rounded box is rounded, and its hole is the box's own
/// curve, so the command has to carry the box's corner radii. It carried
/// none: every shadow was painted as a rectangle with a rectangular hole.
#[test]
fn a_shadow_carries_the_corner_radii_of_its_box() {
    let e = engine();
    let s = dl(&e, "<html><body><div style=\"width:100px;height:50px;background-color:#fff;\
                border-radius: 20px / 10px; box-shadow: 0 0 0 4px #000\"></div></body></html>");
    let shadow = s
        .lines()
        .find(|c| c.starts_with("BoxShadow"))
        .expect("no BoxShadow command");
    assert_eq!(
        shadow.matches("CornerRadius { h: 20.0, v: 10.0 }").count(),
        4,
        "{shadow}"
    );

    let square = dl(&e, "<html><body><div style=\"width:100px;height:50px;background-color:#fff;\
                box-shadow: 0 0 0 4px #000\"></div></body></html>");
    let shadow = square
        .lines()
        .find(|c| c.starts_with("BoxShadow"))
        .expect("no BoxShadow command");
    assert_eq!(
        shadow.matches("CornerRadius { h: 0.0, v: 0.0 }").count(),
        4,
        "{shadow}"
    );
}

#[test]
fn the_shadow_is_emitted_before_the_background() {
    let e = engine();
    let s = dl(&e, "<html><body><div style=\"width:100px;height:50px;background-color:#ff0000;\
                box-shadow: 4px 4px 0 #000\"></div></body></html>");
    let shadow_at = s.find("BoxShadow").expect("no BoxShadow command");
    let bg_at = s
        .find("SolidColor(Color { r: 255, g: 0, b: 0")
        .expect("no red background command");
    assert!(
        shadow_at < bg_at,
        "the outer shadow must be emitted before the background it sits behind"
    );
}

#[test]
fn an_inset_shadow_is_emitted_after_the_background() {
    let e = engine();
    let s = dl(&e, "<html><body><div style=\"width:100px;height:50px;background-color:#ff0000;\
                box-shadow: inset 4px 4px 0 #000\"></div></body></html>");
    let shadow_at = s.find("BoxShadow").expect("no BoxShadow command");
    let bg_at = s
        .find("SolidColor(Color { r: 255, g: 0, b: 0")
        .expect("no red background command");
    assert!(
        shadow_at > bg_at,
        "an inset shadow must be emitted after the background so it paints over it"
    );
}

#[test]
fn a_fully_transparent_shadow_emits_nothing() {
    let e = engine();
    let s = dl(&e, "<html><body><div style=\"width:100px;height:50px;\
                box-shadow: 4px 4px 0 rgba(0,0,0,0)\"></div></body></html>");
    assert!(
        !s.contains("BoxShadow"),
        "a fully transparent shadow must not be emitted, got:\n{s}"
    );
}

// ── display-list reftest negative control (#62) ──

/// A reftest harness whose comparison always returns "equal" passes every
/// `==` case and looks perfect. The comparison must be able to report a
/// MISMATCH.
#[test]
fn the_comparison_can_actually_report_a_difference() {
    let e = engine();
    let red = dl(&e, "<html><body><div style=\"background-color: #ff0000; width: 100px; height: 50px\"></div></body></html>");
    let blue = dl(&e, "<html><body><div style=\"background-color: #0000ff; width: 100px; height: 50px\"></div></body></html>");
    assert_ne!(
        red, blue,
        "NEGATIVE CONTROL FAILED: two documents with different background \
         colours produced identical display lists"
    );
}

// ── descendant / child combinators (#59, #60) ──

#[test]
fn a_descendant_selector_requires_the_ancestor() {
    let attrs = rustkit_dom::AttrMap::new();
    let inside = [anc("div", "hero")];
    let outside: [Ancestor; 0] = [];
    assert!(SelectorMatcher.selector_matches(".hero p", "p", &attrs, &inside, &[], SiblingContext::SOLE));
    assert!(
        !SelectorMatcher.selector_matches(".hero p", "p", &attrs, &outside, &[], SiblingContext::SOLE),
        "a bare <p> outside .hero must not match (the over-match that leaked \
         text-align:center onto cards)"
    );
    assert!(
        !SelectorMatcher.selector_matches(".hero p", "span", &attrs, &inside, &[], SiblingContext::SOLE),
        "the subject still has to match the element itself"
    );
}

#[test]
fn a_descendant_selector_sums_the_specificity_of_its_compounds() {
    // `.hero p` = one class + one type; a bare `p` is one type.
    assert_eq!(SelectorMatcher.selector_specificity(".hero p"), (0, 1, 1));
    assert_eq!(SelectorMatcher.selector_specificity("p"), (0, 0, 1));
}

#[test]
fn a_descendant_matches_a_non_adjacent_ancestor() {
    let attrs = rustkit_dom::AttrMap::new();
    let chain = [anc("div", "hero"), anc("section", "")];
    assert!(SelectorMatcher.selector_matches(".hero p", "p", &attrs, &chain, &[], SiblingContext::SOLE));
}

#[test]
fn a_malformed_group_does_not_kill_its_valid_siblings() {
    let attrs = rustkit_dom::AttrMap::new();
    let ancestors = [anc("ul", "nav")];
    assert!(
        SelectorMatcher.selector_matches("> broken, .nav > li", "li", &attrs, &ancestors, &[], SiblingContext::SOLE),
        "a valid group must still match alongside a malformed one"
    );
}

// ── UA heading scale (#68) ──

#[test]
fn the_heading_scale_is_monotonically_decreasing() {
    let e = engine();
    let attrs = rustkit_dom::AttrMap::new();
    let vars = HashMap::new();
    let sizes: Vec<f32> = ["h1", "h2", "h3", "h4", "h5", "h6"]
        .iter()
        .map(|t| {
            let s = e.lctx.compute_style_for_element(t, &attrs, &[], &vars, &[], &[], SiblingContext::SOLE, None);
            // The UA heading sizes are em of the parent (CH2.B31); the
            // cascade absolutizes them, here against the 16px default.
            match s.font_size {
                rustkit_css::Length::Px(px) => px,
                rustkit_css::Length::Em(em) => em * 16.0,
                other => panic!("<{t}> font-size is {other:?}, expected Px or Em"),
            }
        })
        .collect();
    for w in sizes.windows(2) {
        assert!(w[0] > w[1], "heading sizes must strictly decrease; got {sizes:?}");
    }
}

// ── external CSS does not leak into the next document (#59) ──

#[cfg(feature = "headless")]
#[test]
fn a_new_document_does_not_inherit_the_previous_external_css() {
    let mut e = engine();
    let id = e
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("headless view");
    e.views
        .get_mut(&id)
        .unwrap()
        .external_stylesheets = Rc::new(vec![Stylesheet::parse("p { width: 123px }").expect("css")]);
    e.load_html(id, "<html><body><p>next page</p></body></html>")
        .expect("load_html");
    assert!(
        e.views.get(&id).unwrap().external_stylesheets.is_empty(),
        "a new document must start with no external CSS; the previous \
         page's stylesheet leaked into it"
    );
}
