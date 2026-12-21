//! A percentage height inside a grid item whose children flow inline (a
//! block next to an `<img>`). google's doodle area is that shape: a
//! `height: calc(100% - 200px)` block in a `height: 100%` grid item of a
//! 230px grid. RustKit resolved the percentage against the viewport (600 in
//! an 800px view), Chrome against the item (30). The owner's hand test 12-06.
//!
//! As in the block arm (GR6), an item with a height of its own or one that
//! stretches to its row is a definite base (`a`, `b`); a start-aligned auto
//! item is not, and the percentage is `auto` (`c`).
//!
//! Expected rows from the pinned Chrome for Testing 148.0.7778.216.

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.left) + ':' + Math.round(r.top) + ':' + Math.round(r.width) + ':' + Math.round(r.height);\
    }).join(' ')";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_percent_height_in_an_inline_flow_grid_item_resolves_against_the_item() {
    let html = "<!doctype html><body style='margin:0'>\
        <div style='display:grid;height:230px'><div style='height:100%'>\
        <div id=a style='height:calc(100% - 200px)'></div><img width=50 height=20></div></div>\
        <div style='display:grid;height:100px'><div><div id=b style='height:50%'></div><span>x</span></div></div>\
        <div style='display:grid;height:100px;align-items:start'><div><div id=c style='height:50%'></div><span>x</span></div></div>";
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, html).expect("load_html");
    let value = engine.execute_script(id, BOXES).expect("script");
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    assert_eq!(got, "a:0:0:1280:30 b:0:230:1280:50 c:0:330:1280:0");
}
