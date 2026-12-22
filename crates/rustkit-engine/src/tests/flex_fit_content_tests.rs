//! `width: fit-content` / `max-content` / `min-content` on a flex item whose
//! cross axis is the width (a column container), and `height: fit-content`
//! on a row item. netflix's FAQ heading box is `display: flex; width:
//! fit-content` in a column: RustKit made it 0 wide (`Length::FitContent`
//! read as 0px), so "Frequently Asked Questions" broke one word per line and
//! the section was a narrow column (the owner's hand test 12-06). `max-content`
//! stretched to the container instead. A row item's `height: fit-content`
//! was 0 tall.
//!
//! These sizes are the item's own intrinsic sizes (css-sizing-3 §3.2) and
//! not `auto`, so the item does not stretch.
//!
//! Expected rows from the pinned Chrome for Testing 148.0.7778.216.

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.left) + ':' + Math.round(r.top) + ':' + Math.round(r.width) + ':' + Math.round(r.height);\
    }).join(' ')";

const H2: &str = "<h2 style='margin:0'>Frequently Asked Questions</h2>";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn intrinsic_size_keywords_on_flex_items_are_as_in_chrome() {
    let html = format!(
        "<!doctype html><body style='margin:0'>\
         <div style='display:inline-flex;flex-direction:column;width:984px'>\
         <div id=a style='display:flex;flex-wrap:wrap;width:fit-content'>{H2}</div>\
         <div id=b style='--w:fit-content;display:flex;width:var(--w,inherit)'>{H2}</div>\
         <div id=c style='width:fit-content'>{H2}</div></div>\
         <div style='display:flex;flex-direction:column;width:984px'>\
         <div id=f style='display:flex;width:fit-content'>{H2}</div>\
         <div id=g style='display:flex;width:max-content'>{H2}</div>\
         <div id=h style='width:min-content'>{H2}</div>\
         <div id=i style='width:fit-content;padding:0 10px;margin:0 5px'>{H2}</div></div>\
         <div style='display:flex;flex-direction:column;width:100px'>\
         <div id=j style='width:fit-content'>{H2}</div></div>\
         <div style='display:flex;height:100px'><div id=k style='height:fit-content'>\
         <h2 style='margin:0'>FAQ</h2></div></div>"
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
        "a:0:0:289:28 b:0:28:289:28 c:0:56:289:28 f:0:84:289:28 g:0:112:289:28 \
         h:0:140:113:84 i:5:224:309:28 j:0:252:113:84 k:0:336:49:28"
    );
}

/// A row item's `height: fit-content` is its content height, and the item
/// is aligned by `align-items` / `align-self` like any unstretched item.
/// github's header bar (`display: flex; align-items: center; height: 68px`)
/// holds a `height: fit-content` column menu: the batch 187 A/B had it at
/// the bar's top, 16 px above Chrome, because the keyword counted as a
/// definite cross size that was never measured. Reduced from github.com.
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_fit_content_height_row_item_is_aligned_at_its_content_height() {
    let html = "<!doctype html><body style='margin:0'>\
         <header><div style='display:flex;align-items:center;height:100%;min-height:68px'>\
         <div id=a style='width:48px;height:32px'></div>\
         <div id=m style='height:fit-content;flex:1 1 auto;display:flex;flex-direction:column'>\
         <div id=w style='display:flex;align-self:flex-start;align-items:center;width:100%;height:100%'>\
         <span style='display:block;height:36px;width:80px'></span></div></div></div></header>\
         <div style='display:flex;align-items:center;min-height:68px'>\
         <div id=n style='height:fit-content'><h2 style='margin:0'>FAQ</h2></div>\
         <div id=o><h2 style='margin:0'>FAQ</h2></div></div>\
         <div style='display:flex;align-items:flex-end;height:68px'>\
         <div id=e style='height:fit-content'><h2 style='margin:0'>FAQ</h2></div></div>\
         <div style='display:flex;height:68px'>\
         <div id=s style='height:fit-content'><h2 style='margin:0'>FAQ</h2></div>\
         <div id=t style='align-self:center;height:fit-content'><h2 style='margin:0'>FAQ</h2></div></div>";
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
    assert_eq!(
        got,
        "a:0:18:48:32 m:48:16:1232:36 w:48:16:1232:36 n:0:88:49:28 o:49:88:49:28 \
         e:0:176:49:28 s:0:204:49:28 t:49:224:49:28"
    );
}

/// wikipedia vector-2022's title bar and page tabs (en.wikipedia.org/wiki/
/// Web_browser), reduced. The tabs (`.vector-tab-noicon a`: `inline-flex;
/// align-items: center; min-height: 32px`) centre their label: Chrome 148
/// has it 8 px into the 32 px tab, and so did #1729 (the label used to sit
/// at the tab's top). But the label then sat 7 px lower than Chrome under
/// the heading, because the title bar above was 50 px tall, not 39.6: the
/// language button's absolutely positioned `<input type=checkbox>` (the
/// dropdown toggle) kept the collapsible space after it, the space opened a
/// line before the `inline-flex` label in the shrink-to-fit float, and the
/// label wrapped under it (18 px down). css-text §4.1.1: an out-of-flow box
/// is not on the line, so spaces collapse across it (Chrome: `X <abs> Y` is
/// one space; RustKit had two after a control and none after a span).
#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn wikipedia_title_bar_and_tabs_sit_as_in_chrome() {
    let html = "<!doctype html><meta charset=utf-8><style>\
         body{margin:0;font-family:sans-serif} ul{margin:0;padding:0;list-style:none}\
         .tb{display:flex;align-items:center;width:752px}\
         h1{margin:0;flex-grow:1;font:28.8px/1.375 serif;display:flow-root}\
         #p{position:relative;float:right;box-sizing:border-box;flex-shrink:0}\
         #cb{position:absolute;top:0;left:0;z-index:1;opacity:0;width:100%;height:100%;margin:0;padding:0;display:flex}\
         #l{display:inline-flex;align-items:center;min-height:32px;box-sizing:border-box;\
         border:1px solid transparent;padding:0 12px;gap:6px;font-size:14px}\
         .icon{display:inline-block;width:20px;height:20px}\
         .bar{display:flex;justify-content:space-between;font-size:14px;width:752px}\
         .list{display:flex;align-items:center} li{white-space:nowrap;margin:0 8px}\
         li a{display:inline-flex;align-items:center;min-height:32px}\
         </style><div class=tb id=tb><h1 id=h>Web browser</h1>\n<div id=p>\n\t<input type=checkbox id=cb>\n\t\
         <label id=l><span class=icon></span><span id=lt>145 languages</span></label>\n</div></div>\
         <div class=bar id=bar><nav><ul class=list><li><a id=a><span id=at>Article</span></a></li>\
         <li><a><span>Talk</span></a></li></ul></nav></div>\
         <p style='position:relative;margin:0;font:16px Arial'><span id=x1>X</span> \
         <input type=checkbox style='position:absolute;left:0'> <span id=y1>Y</span></p>\
         <p style='position:relative;margin:0;font:16px Arial'><span>X</span> \
         <span style='position:absolute;left:0'>q</span> <span id=y2>Y</span></p>";
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, html).expect("load_html");
    let value = engine
        .execute_script(
            id,
            "['tb','h','p','l','lt','bar','a','at'].map(function (i) { var r = document.getElementById(i).getBoundingClientRect();\
             return i + ':' + r.top.toFixed(1) + ':' + r.height.toFixed(1); }).join(' ') + ' y1:' + \
             document.getElementById('y1').getBoundingClientRect().left.toFixed(1) + ' y2:' + \
             document.getElementById('y2').getBoundingClientRect().left.toFixed(1)",
        )
        .expect("script");
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    // Chrome for Testing 148: tops and heights, and the left of the text
    // after the spaces around an absolutely positioned control and span.
    assert_eq!(
        got,
        "tb:0.0:39.6 h:0.0:39.6 p:3.8:32.0 l:3.8:32.0 lt:11.8:16.0 bar:39.6:32.0 a:39.6:32.0 at:47.6:16.0 \
         y1:15.1 y2:15.1"
    );
}

/// The other side of the same rule (WPT css-position/position-absolute-in-
/// inline-006, 007b, 008a, 009, 011): a span that ends `XXXXX <abs> ` at the
/// end of its block's last line keeps no trailing space, so it is as wide as
/// `XXXXX`. Taking the whitespace after the absolute box for the space's
/// neighbour kept one, and the span (and the absolute box sized from it) was
/// a space too wide. Inside a line, `XXXXX <abs> ZZ` keeps one space. Chrome
/// for Testing 148: each span the width of its control.
#[test]
fn a_space_before_an_absolute_box_at_a_line_end_is_not_kept() {
    let html = "<!doctype html><body style='margin:0;font:16px Arial'>\
         <div style='width:600px'>XX <span id=a>XXXXX </span>\n</div>\
         <div style='width:600px'>XX <span id=b>XXXXX <i style='position:absolute'></i></span>\n</div>\
         <div style='width:600px'>XX <span id=c>XXXXX <i style='position:absolute'></i> </span>\n</div>\
         <div style='width:600px'>XX <span id=k>XXXXX</span></div>\
         <div style='width:600px'>XX <span id=m>XXXXX <i style='position:absolute'></i> ZZ</span></div>\
         <div style='width:600px'>XX <span id=k2>XXXXX ZZ</span></div>";
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, html).expect("load_html");
    let value = engine
        .execute_script(
            id,
            "['a','b','c','k','m','k2'].map(function (i) { return i + ':' + \
             document.getElementById(i).getBoundingClientRect().width.toFixed(1); }).join(' ')",
        )
        .expect("script");
    let got = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value);
    let w: std::collections::HashMap<&str, &str> =
        got.split(' ').filter_map(|p| p.split_once(':')).collect();
    let (k, k2) = (w["k"], w["k2"]);
    let want = format!("a:{k} b:{k} c:{k} k:{k} m:{k2} k2:{k2}");
    assert_eq!(got, want, "spans against their controls (Chrome 148: equal)");
}
