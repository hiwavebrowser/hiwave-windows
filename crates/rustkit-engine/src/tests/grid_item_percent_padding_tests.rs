//! GRID-ITEM-PERCENT-PADDING (WALMART-CARD-WRAPPER-HEIGHT): percentage
//! padding and margins resolve against the inline size of the containing
//! block (CSS 2.1 §8.3, §8.4). For a grid item that is its GRID AREA
//! (css-grid-1 §6.5), and for a grid item's child it is the item.
//!
//! The engine lays a grid item's subtree out once against the whole grid
//! container before the tracks are sized. Three places kept that pass's
//! figures:
//! - a grid item's own percentage padding resolved against its border box,
//!   so `height: 0; padding-bottom: 50%` came out 0 tall. Its percentage
//!   margins came out 0.
//! - a child of a block grid item had its horizontal edges recomputed
//!   against the item, but kept the vertical ones from the container.
//! - a child of a flex grid item kept all four padding edges from the
//!   container.
//! walmart's homepage carousel is a `display: grid` list of 434px columns,
//! each a column-flex `li` holding a `padding-bottom: 133.108%` card. Every
//! card came out 1640 tall (133% of the 1232px list), where Chrome has 578.
//!
//! Expected numbers: Chrome for Testing 148, headless,
//! `getBoundingClientRect` of `#o` (x, y, width, height), rounded. Every
//! grid column is 200px wide in a 600px container.

use super::*;

const CASES: &[(&str, &str, &str)] = &[
    ("walmart-shape", r#"<!doctype html><body style='margin:0'><div style='width:600px'><ul style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px;margin:0;padding:0;list-style:none'><li style='display:flex;flex-direction:column;align-items:center'><div id=o style='width:100%;height:0;padding-bottom:50%;margin-top:4px'></div></li><li>x</li></ul></div></body>"#, "0,4,200,100"),
    ("block-item-child", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div><div id=o style='width:100%;height:0;padding-bottom:50%;margin-top:4px'></div></div><div>x</div></div></div></body>"#, "0,4,200,100"),
    ("flex-item-child-stretch", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div style='display:flex;flex-direction:column'><div id=o style='width:100%;height:0;padding-bottom:50%;margin-top:4px'></div></div></div></div></body>"#, "0,4,200,100"),
    ("flex-row-item-child", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div style='display:flex'><div id=o style='width:50px;height:10px;padding-left:10%;padding-top:10%'></div></div></div></div></body>"#, "0,0,70,30"),
    ("block-child-padding-lr", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div><div id=o style='height:10px;padding:0 10%'></div></div></div></div></body>"#, "0,0,200,10"),
    ("block-child-margin-top", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div><div id=o style='height:10px;margin-top:10%'></div></div></div></div></body>"#, "0,20,200,10"),
    ("block-grandchild", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div><div><div id=o style='height:0;padding-bottom:50%'></div></div></div></div></div></body>"#, "0,0,200,100"),
    ("item-own-padding", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div id=o style='height:0;padding-bottom:50%'></div><div>x</div></div></div></body>"#, "0,0,200,100"),
    ("item-own-padding-lr", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px'><div id=o style='height:10px;padding:0 10%'></div></div></div></body>"#, "0,0,200,10"),
    ("item-own-padding-start", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px;justify-items:start'><div id=o style='width:50px;height:10px;padding:10% 10% 0 0'></div></div></div></body>"#, "0,0,70,30"),
    ("item-own-margin-top", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-auto-flow:column;grid-auto-columns:200px;gap:10px;align-items:start'><div id=o style='height:10px;margin-top:10%'></div></div></div></body>"#, "0,20,200,10"),
    ("template-cols", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:200px 1fr'><div><div id=o style='width:100%;height:0;padding-bottom:50%;margin-top:4px'></div></div><div>x</div></div></div></body>"#, "0,4,200,100"),
    ("fr-cols", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:1fr 2fr'><div><div id=o style='width:100%;height:0;padding-bottom:50%;margin-top:4px'></div></div><div>x</div></div></div></body>"#, "0,4,200,100"),
    ("ctrl-block-in-block", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='width:200px'><div id=o style='width:100%;height:0;padding-bottom:50%;margin-top:4px'></div></div></div></body>"#, "0,4,200,100"),
];

#[test]
fn grid_percent_padding_and_margins_resolve_against_the_area() {
    let mut wrong = Vec::new();
    for (name, html, chrome) in CASES {
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine
            .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
            .expect("view");
        engine.load_html(view, html).expect("load");
        let got = engine
            .execute_script(
                view,
                "(function () { var r = document.getElementById('o').getBoundingClientRect(); \
                 return String([r.x, r.y, r.width, r.height].map(Math.round).join(',')); })()",
            )
            .expect("script");
        let got = got.trim_start_matches("String(\"").trim_end_matches("\")").to_string();
        if got != *chrome {
            wrong.push(format!("{name}: chrome {chrome} here {got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
