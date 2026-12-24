//! `vertical-align: text-top` and `text-bottom` on atomic inlines.
//!
//! CSS 2.1 §10.8.1: `text-top` aligns the box's top with the top of the
//! parent's content area (its font's ascent above the baseline), and
//! `text-bottom` aligns its bottom with the bottom of that content area (the
//! font's descent below the baseline). The parent is the inline box the atomic
//! sits in, or the block's strut. Neither depends on the box's own baseline.
//!
//! RustKit aligned both as `baseline`: a text-top inline-block with three
//! lines put its last line on the line's baseline and made the line 54 tall
//! (Chrome 32), and once an inline-flex's baseline became its first item's
//! first line (FLEX-FIRST-BASELINE), netflix's header controls
//! (`display: inline-flex; vertical-align: text-top`, case `d`) made their
//! lines 36 tall instead of 32.
//!
//! Each case is a 600 px block; its height is the line's. `e` to `h` use a
//! 30 px line-height, so the parent's text top and bottom are inside the line
//! (half-leading), not at its edges as for `top` and `bottom`. Expected rows
//! from the pinned Chrome for Testing 148.0.7778.216.

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.top) + ':' + Math.round(r.height);\
    }).join(' ')";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn text_top_and_text_bottom_align_to_the_parents_content_area() {
    let html = concat!(
        "<!doctype html><body style='margin:0;font:16px Helvetica'>",
        "<div id=a style='width:600px'><div id=ai style='display:inline-block;vertical-align:text-top;width:50px;height:32px'>x<br>y<br>z</div></div>",
        "<div id=b style='width:600px'>x<div id=bi style='display:inline-block;vertical-align:text-top;width:50px;height:32px'></div></div>",
        "<div id=c style='width:600px'>x<div id=ci style='display:inline-block;vertical-align:text-bottom;width:50px;height:32px'>x</div></div>",
        "<div id=d style='width:600px'><span style='display:block'><div id=di style='display:inline-flex;vertical-align:text-top'><span style='display:block;overflow:hidden;width:1px;height:1px;font-size:12px;line-height:14px'>Lang</span><div style='display:flex;align-items:center;width:129px;height:32px;line-height:16px'><div style='width:16px;height:16px'></div></div></div></span></div>",
        "<div id=e style='width:600px;line-height:30px'>x<div id=ei style='display:inline-block;vertical-align:text-top;width:50px;height:10px'></div></div>",
        "<div id=f style='width:600px;line-height:30px'>x<div id=fi style='display:inline-block;vertical-align:text-bottom;width:50px;height:10px'></div></div>",
        "<div id=g style='width:600px;line-height:30px'>x<div id=gi style='display:inline-block;vertical-align:text-top;width:50px;height:50px'></div></div>",
        "<div id=h style='width:600px;line-height:30px'>x<div id=hi style='display:inline-block;vertical-align:text-bottom;width:50px;height:50px'></div></div>",
        "<div id=i style='width:600px'>x<span style='font-size:32px'>X<div id=ii style='display:inline-block;vertical-align:text-top;width:50px;height:10px'></div></span></div>",
        "<div id=j style='width:600px'>x<div id=ji style='display:inline-flex;vertical-align:text-top;align-items:center;height:32px'><span style='font-size:12px'>a</span></div>y</div>",
        "<div id=k style='width:600px'>x<div id=ki style='display:inline-block;vertical-align:text-top;width:50px;height:32px'></div><div id=kj style='display:inline-block;vertical-align:text-bottom;width:50px;height:32px'></div></div>",
        "<div id=l style='width:600px;font-size:0'><div id=li style='display:inline-block;vertical-align:text-top;width:50px;height:20px'></div></div>",
        "</body>",
    );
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
        "a:0:32 ai:0:32 b:32:32 bi:32:32 c:64:32 ci:64:32 d:96:32 di:96:32 \
         e:128:30 ei:134:10 f:158:30 fi:172:10 g:188:56 gi:194:50 h:244:56 hi:244:50 \
         i:300:37 ii:300:10 j:337:32 ji:337:32 k:369:46 ki:383:32 kj:369:32 l:415:20 li:415:20"
    );
}
