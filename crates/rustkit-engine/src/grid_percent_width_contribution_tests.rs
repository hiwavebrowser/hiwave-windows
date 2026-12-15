//! GRID-PERCENT-WIDTH-CONTRIBUTION (SHOPIFY-MEGAMENU-GRID-ITEMS): a grid
//! item's percentage `width` or `min-width` resolves against its grid area,
//! which is not known while the columns are being sized. For the column's
//! contribution the percentage behaves as `auto` (css-grid-1 §11.5,
//! css-sizing-3 §5.2.1). The engine resolved it against the whole grid
//! container, so a `width: 100%` item made its `3fr` column the entire grid
//! and pushed its neighbour to 0. shopify's mega-menu is a `3fr 1fr` grid
//! with a `width: 100%` flex list in the first column: the list came out
//! 1100 wide (Chrome 148: 764), and its `calc(33.3333% - 26.6667px)` items
//! 340 instead of 228.
//!
//! Expected numbers: Chrome for Testing 148, headless, a 1280x800 view,
//! `getBoundingClientRect` of `#o` (x, y, width, height), rounded.

use super::*;

const CASES: &[(&str, &str, &str)] = &[
    ("flex-fr", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:3fr 1fr;width:400px'><div id=o style='display:flex;width:100%;height:10px'></div><div></div></div></div></body>"#, "0,0,300,10"),
    ("flex-fr-sib", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:3fr 1fr;width:400px'><div style='display:flex;width:100%;height:10px'></div><div id=o style='height:10px'></div></div></div></body>"#, "300,0,100,10"),
    ("block-fr", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:3fr 1fr;width:400px'><div id=o style='width:100%;height:10px'></div><div></div></div></div></body>"#, "0,0,300,10"),
    ("block-fr-sib", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:3fr 1fr;width:400px'><div style='width:100%;height:10px'></div><div id=o style='height:10px'></div></div></div></body>"#, "300,0,100,10"),
    ("flex-fr-50", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:3fr 1fr;width:400px'><div id=o style='display:flex;width:50%;height:10px'></div><div></div></div></div></body>"#, "0,0,150,10"),
    ("grid-fr", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:3fr 1fr;width:400px'><div id=o style='display:grid;width:100%;height:10px'></div><div></div></div></div></body>"#, "0,0,300,10"),
    ("flex-fr-minmax", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:minmax(0,3fr) minmax(0,1fr);width:400px'><div id=o style='display:flex;width:100%;height:10px'></div><div></div></div></div></body>"#, "0,0,300,10"),
    ("flex-auto-track", r#"<!doctype html><body style='margin:0'><div style='width:600px'><div style='display:grid;grid-template-columns:auto 100px;width:400px'><div id=o style='display:flex;width:100%;height:10px'></div><div></div></div></div></body>"#, "0,0,300,10"),
    ("areas-full", r#"<!doctype html><body style='margin:0'><div style="display:grid;grid-template-columns:3fr 1fr;column-gap:40px;padding:0 90px;width:1280px;box-sizing:border-box;grid-template-areas:'items aside' 'belt belt'"><ul id=o style='display:flex;flex-wrap:wrap;column-gap:40px;width:100%;margin:0;padding:0;list-style:none;grid-area:items'><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li></ul><div style='grid-area:belt;height:10px'></div><div style='grid-area:aside;width:296px;height:10px'></div></div></body>"#, "90,0,764,20"),
    ("areas-li", r#"<!doctype html><body style='margin:0'><div style="display:grid;grid-template-columns:3fr 1fr;column-gap:40px;padding:0 90px;width:1280px;box-sizing:border-box;grid-template-areas:'items aside' 'belt belt'"><ul style='display:flex;flex-wrap:wrap;column-gap:40px;width:100%;margin:0;padding:0;list-style:none;grid-area:items'><li id=o style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li></ul><div style='grid-area:belt;height:10px'></div><div style='grid-area:aside;width:296px;height:10px'></div></div></body>"#, "90,0,228,20"),
    ("areas-aside-auto", r#"<!doctype html><body style='margin:0'><div style="display:grid;grid-template-columns:3fr 1fr;column-gap:40px;padding:0 90px;width:1280px;box-sizing:border-box;grid-template-areas:'items aside' 'belt belt'"><ul id=o style='display:flex;flex-wrap:wrap;column-gap:40px;width:100%;margin:0;padding:0;list-style:none;grid-area:items'><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li></ul><div style='grid-area:belt;height:10px'></div><div style='grid-area:aside;height:10px'></div></div></body>"#, "90,0,795,20"),
    ("areas-no-belt", r#"<!doctype html><body style='margin:0'><div style="display:grid;grid-template-columns:3fr 1fr;column-gap:40px;padding:0 90px;width:1280px;box-sizing:border-box;grid-template-areas:'items aside'"><ul id=o style='display:flex;flex-wrap:wrap;column-gap:40px;width:100%;margin:0;padding:0;list-style:none;grid-area:items'><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li></ul><div style='grid-area:aside;width:296px;height:10px'></div></div></body>"#, "90,0,764,20"),
    ("no-areas", r#"<!doctype html><body style='margin:0'><div style="display:grid;grid-template-columns:3fr 1fr;column-gap:40px;padding:0 90px;width:1280px;box-sizing:border-box;"><ul id=o style='display:flex;flex-wrap:wrap;column-gap:40px;width:100%;margin:0;padding:0;list-style:none;'><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li><li style='width:calc(33.3333% - 26.6667px);height:20px'></li></ul><div style='width:296px;height:10px'></div></div></body>"#, "90,0,764,20"),
];

#[test]
fn a_percent_width_does_not_size_a_grid_column() {
    let mut wrong = Vec::new();
    for (name, html, chrome) in CASES {
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine
            .create_headless_view(Bounds { x: 0, y: 0, width: 1280, height: 800 })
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
