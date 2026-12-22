//! A `<button>` with `width: auto` is as wide as its fit-content size (HTML
//! rendering §15.5.3: min(max-content, max(min-content, available))) whatever
//! its `display`. It never fills its container. RustKit sized a text-only
//! button (a form-control leaf) that way, but a button with element children
//! is an ordinary block, flex or grid box, and filled. eBay's header chevron
//! (`<button style="display:flex"><span/><svg/></button>` in a 2px-wide
//! flyout target) was 2px wide, its svg flexed to 0.
//!
//! An `<svg>` whose used width or height is 0 renders nothing (SVG 2 §8.2).
//! The svg above draws its icon through `<use>` of a sprite `<symbol>`. With
//! no viewBox of its own and a 0px viewport, it fell back to the 300x150
//! default viewport and drew the 12-unit chevron at x12.5 across the header.
//!
//! Numbers: Chrome for Testing 148.0.7778.216 (mac-arm64),
//! `getBoundingClientRect` rounded, on the same markup.

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.left) + ':' + Math.round(r.top) + ':' + Math.round(r.width) + ':' + Math.round(r.height);\
    }).join(' ')";

const CHEVRON: &str = r#"<svg style="width:12px;height:12px" viewBox="0 0 12 12"><path d="M2 4l4 4 4-4" stroke="black" fill="none"/></svg>"#;

fn view(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    engine.load_html(id, html).expect("load_html");
    (engine, id)
}

/// `id -> width`, from the page's own `getBoundingClientRect`.
fn widths(engine: &mut Engine, id: EngineViewId) -> std::collections::HashMap<String, i64> {
    let value = engine.execute_script(id, BOXES).expect("script");
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string();
    got.split(' ')
        .filter_map(|b| {
            let f: Vec<&str> = b.split(':').collect();
            Some((f.first()?.to_string(), f.get(3)?.parse().ok()?))
        })
        .collect()
}

fn page(body: &str) -> String {
    format!(
        "<!doctype html><html><head><style>body{{margin:0}}button{{font:16px/20px Arial;padding:0;border:0}}</style></head><body>{body}</body></html>"
    )
}

/// Chrome: the flex button in a 2px container is 73 wide (its min-content:
/// the label wraps to "category"), the block one 61; in a 400px container
/// the flex button is its max-content, 137.
#[test]
fn a_button_with_element_children_shrinks_to_fit_content() {
    let (mut engine, id) = view(&page(&format!(
        r#"<div style="width:2px;margin-left:100px"><button id="b1" style="display:flex;align-items:center"><span>Shop by category</span>{CHEVRON}</button></div>
<div style="width:2px;margin-left:100px"><button id="b2" style="display:block"><span>Shop by category</span>{CHEVRON}</button></div>
<div style="width:400px"><button id="b3" style="display:flex;align-items:center"><span>Shop by category</span>{CHEVRON}</button></div>"#
    )));
    let w = widths(&mut engine, id);
    assert_eq!(
        (w["b1"], w["b2"], w["b3"]),
        (73, 61, 137),
        "flex 2px / block 2px / flex 400px"
    );
}

/// Chrome: a block button with one span child is its label plus 4px padding
/// and 2px border a side, 49; a grid one is its widest line, 37; an explicit
/// width is kept, 200.
#[test]
fn a_block_or_grid_button_with_a_child_is_as_wide_as_its_content() {
    let (mut engine, id) = view(&page(
        r#"<div style="width:400px"><button id="b4" style="display:block;padding:0 4px;border:2px solid #333"><span>Shop</span></button></div>
<div style="width:400px"><button id="b5" style="display:flex;width:200px"><span>Shop</span></button></div>
<div style="width:400px"><button id="b6" style="display:grid"><span>Shop</span><span>now</span></button></div>"#,
    ));
    let w = widths(&mut engine, id);
    assert_eq!(
        (w["b4"], w["b5"], w["b6"]),
        (49, 200, 37),
        "block / explicit / grid"
    );
}

/// How many stroke or fill commands the view's display list holds.
fn shape_commands(engine: &Engine, id: EngineViewId) -> usize {
    let list = engine.views[&id]
        .display_list
        .as_ref()
        .expect("a display list");
    list.commands
        .iter()
        .filter(|c| {
            let d = format!("{c:?}");
            d.starts_with("Polyline")
                || d.starts_with("Path")
                || d.starts_with("Stroke")
                || d.starts_with("Fill")
        })
        .count()
}

/// eBay's icon idiom: an `<svg>` with no viewBox that draws a sprite
/// `<symbol>` through `<use>`. With a 0 width or a 0 height it paints
/// nothing in Chrome; at 12x12 it paints the chevron once.
#[test]
fn an_svg_with_a_zero_used_width_or_height_paints_nothing() {
    let sprite = r#"<svg style="display:none"><symbol id="c" viewBox="0 0 12 12"><path d="M2 4l4 4 4-4" stroke="black" fill="none"/></symbol></svg>"#;
    for (size, expected) in [
        ("width:0;height:12px", 0),
        ("width:12px;height:0", 0),
        ("width:12px;height:12px", 1),
    ] {
        let (engine, id) = view(&format!(
            r##"<!doctype html><body style="margin:0">{sprite}<div style="margin:20px"><svg style="{size}"><use href="#c"></use></svg></div></body>"##
        ));
        assert_eq!(shape_commands(&engine, id), expected, "svg {size}");
    }
}
