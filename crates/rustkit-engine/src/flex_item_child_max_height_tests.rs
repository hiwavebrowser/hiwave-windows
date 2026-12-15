//! A flex item's content height honours its children's `max-height`.
//!
//! netflix's FAQ answers are `overflow: hidden; max-height: 0` blocks inside
//! the items of a column flex container. The measure that gives an item its
//! content height (`content_border_height_impl` in rustkit-layout's flex.rs)
//! took each child's full content height, so every collapsed answer kept its
//! lines' height (54 px for three lines) and the FAQ ran long. A child's
//! fixed `height` was not clamped by its `max-height` either.
//!
//! `max-height` clamps first and `min-height` wins over it (CSS 2.1 §10.7); a
//! percentage against the item's indefinite height is `none`; `calc()` with
//! no percentage resolves. Expected rows from the pinned Chrome for Testing
//! 148.0.7778.216.

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.top) + ':' + Math.round(r.height);\
    }).join(' ')";

const LINES: &str = "a<br>b<br>c";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_column_flex_items_content_height_takes_its_childrens_max_height() {
    let item = |id: &str, style: &str| format!("<div id={id}><div style='{style}'>{LINES}</div></div>");
    let html = format!(
        "<!doctype html><body style='margin:0;font:16px/18px Helvetica'>\
         <div style='display:flex;flex-direction:column;width:400px'>{}{}{}{}{}{}{}{}\
         <div id=i style='display:flex'><div><div style='overflow:hidden;max-height:0'>{LINES}</div></div></div>\
         <div id=j><div style='height:100px;max-height:20px;overflow:hidden'>a</div></div>\
         {}<div id=l><div><div style='max-height:0;overflow:hidden'>{LINES}</div>z</div></div>\
         </div><div id=after>after</div></body>",
        item("a", "max-height:0;overflow:hidden"),
        item("b", "max-height:10px;overflow:hidden"),
        item("c", "max-height:1em;overflow:hidden"),
        item("d", "max-height:50%;overflow:hidden"),
        item("e", "max-height:10px;padding:5px;overflow:hidden"),
        item("f", "max-height:10px;padding:5px;box-sizing:border-box;overflow:hidden"),
        item("g", "max-height:0"),
        item("h", "max-height:30px;min-height:40px;overflow:hidden"),
        item("k", "max-height:calc(5px + 5px);overflow:hidden"),
    );
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, &html).expect("load_html");
    let value = engine.execute_script(id, BOXES).expect("script");
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    assert_eq!(
        got,
        "a:0:0 b:0:10 c:10:16 d:26:54 e:80:20 f:100:10 g:110:0 h:110:40 \
         i:150:0 j:150:20 k:170:10 l:180:18 after:198:18"
    );
}
