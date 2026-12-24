//! ABSPOS-STATIC-BLOCK-CB: an absolutely positioned box inside a
//! non-positioned BLOCK takes the nearest positioned ancestor's padding box
//! as its containing block (CSS 2.1 §10.1), not the block's. The engine
//! anchored it to its parent: workspace.google's floating label (`left:
//! 16px` under a static notch span inside the positioned outline) sat 12px
//! right of Chrome's and its `max-width: calc(100% - 32px)` clipped it to
//! "Busine...". #1733 fixed the same for a non-positioned inline.
//!
//! Expected numbers: Chrome for Testing 148.0.7778.216, headless, an
//! 800x600 view, `getBoundingClientRect` of `#o` (x, y, width, height),
//! rounded. A transformed box is a containing block (css-transforms-1 §3):
//! `transformed-parent` keeps the parent, `transformed-cb` is the outer box.
//! So does every other box that holds fixed boxes (#1765 R1): `will-change` naming a transform
//! or filter property, `contain: paint | layout | strict | content`, the `translate` / `rotate` /
//! `scale` properties, `perspective`, `transform-style: preserve-3d`. `contain: size` and
//! `will-change: opacity` are not, and keep the outer box.

use super::*;

const CASES: &[(&str, &str, &str)] = &[
    ("block", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "26,14,50,5"),
    ("two-blocks", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='padding:7px'><div style='margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></div></body>"#, "26,14,50,5"),
    ("right-bottom", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;right:3px;bottom:2px;width:50px;height:5px'></div></div></div></body>"#, "317,103,50,5"),
    ("insets", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='margin:6px 12px;width:82px;height:30px'><div id=o style='position:absolute;top:0;left:0;right:0;bottom:0'></div></div></div></body>"#, "10,10,360,100"),
    ("flex-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='display:flex;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "26,14,50,5"),
    ("transformed-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='transform:translateX(0);margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("static-pos", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='margin-left:12px;width:82px;height:56px'><div style='height:9px'></div><div id=o style='position:absolute;width:50px;height:5px'></div></div></div></body>"#, "22,19,50,5"),
    ("transformed-cb", r#"<!doctype html><body style='margin:0'><div style='transform:translateX(0);width:360px;height:100px;margin:10px'><div style='margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "26,14,50,5"),
    ("will-change:transform-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='will-change:transform;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("contain:paint-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='contain:paint;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("contain:layout-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='contain:layout;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("contain:strict-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='contain:strict;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("contain:content-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='contain:content;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("translate:0px-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='translate:0px;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("rotate:0deg-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='rotate:0deg;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("scale:1-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='scale:1;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("perspective:100px-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='perspective:100px;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("transform-style:preserve-3d-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='transform-style:preserve-3d;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("will-change:filter-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='will-change:filter;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "38,14,50,5"),
    ("contain:size-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='contain:size;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "26,14,50,5"),
    ("will-change:opacity-parent", r#"<!doctype html><body style='margin:0'><div style='position:relative;width:360px;height:100px;margin:10px'><div style='will-change:opacity;margin-left:12px;width:82px;height:56px'><div id=o style='position:absolute;top:4px;left:16px;width:50px;height:5px'></div></div></div></body>"#, "26,14,50,5"),
];

#[test]
fn an_abspos_box_in_a_static_block_anchors_to_the_positioned_ancestor() {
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
