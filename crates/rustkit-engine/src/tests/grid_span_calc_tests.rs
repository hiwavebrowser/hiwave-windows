//! A grid line given as `calc()`: `grid-column-end: span calc(var(--e) -
//! var(--s) + 1)`. workspace.google.com places every section of the page with
//! that shape; RustKit read the line as `auto`, so each item took one 100px
//! column and the whole page collapsed (the owner's hand test 12-06).
//!
//! css-grid-1 §8.3: the span count and the line number are `<integer>`s, and
//! a `calc()` that resolves to a number is one (rounded to the nearest
//! integer). `a` is the plain `span 8` control.
//!
//! Expected rows from the pinned Chrome 148 (each item 800px wide at x 200).

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.left) + ':' + Math.round(r.top) + ':' + Math.round(r.width) + ':' + Math.round(r.height);\
    }).join(' ')";

#[cfg(all(target_os = "macos", feature = "headless"))]
fn boxes(html: &str) -> String {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, html).expect("load_html");
    let value = engine.execute_script(id, BOXES).expect("script");
    value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string()
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_calc_span_and_a_calc_line_place_a_grid_item_as_in_chrome() {
    let html = "<!doctype html><body style='margin:0'>\
        <div style='display:grid;grid-template-columns:repeat(12,100px)'>\
        <div id=a style='grid-column-start:3;grid-column-end:span 8;height:10px'></div>\
        <div id=b style='--s:3;--e:10;grid-column-start:var(--s);grid-column-end:span calc(var(--e) - var(--s) + 1);height:10px'></div>\
        <div id=c style='grid-column-start:3;grid-column-end:span calc(8);height:10px'></div>\
        <div id=d style='grid-column:3 / span calc(10 - 3 + 1);height:10px'></div>\
        <div id=e style='grid-column:calc(1 + 2) / calc(22 / 2);height:10px'></div>\
        <div id=f style='grid-area:auto / calc(2 + 1) / auto / span calc(4 * 2);height:10px'></div>\
        </div>";
    assert_eq!(
        boxes(html),
        "a:200:0:800:10 b:200:10:800:10 c:200:20:800:10 d:200:30:800:10 \
         e:200:40:800:10 f:200:50:800:10"
    );
}
