//! A pointer restyle that has to be laid out names the property that needs it.
//!
//! `restyle_needs_layout` named the FIRST property that differed between the kept and the fresh
//! style, paint properties included. A hover that adds an outline and also rounds the corners
//! was logged as `restyle_miss="style: outline"`, and `outline` is the property the short path
//! copies; the one that forced the layout (`border_top_left_radius`) was never named. A
//! release session of 2026-12-17 has three of those lines on github.
//!
//! Run by the engine suite (`cargo test -p rustkit-engine --lib --features headless
//! hover_miss_label_tests`), the headless-engine stage of the batch gate.

use super::hover_restyle_tests::{hover, last_miss, skipped};
use super::*;

const PAGE: &str = "<!DOCTYPE html><style>body{margin:0}\
    #a{width:100px;height:50px;background:#eee}\
    #a:hover{outline:3px solid red;border-radius:8px}</style><div id=a></div>";

#[test]
fn a_miss_names_the_property_that_needs_layout_not_a_paint_one() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        })
        .expect("view");
    engine.load_html(view, PAGE).expect("load_html");
    hover(&mut engine, view, (10.0, 10.0));
    assert_eq!(skipped(&engine, view), 0, "a radius is laid out");
    assert_eq!(last_miss(), "style: border_top_left_radius");
}
