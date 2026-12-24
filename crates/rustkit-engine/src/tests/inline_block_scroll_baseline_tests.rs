//! The baseline of an inline-block, inline-flex or inline-grid when its
//! content holds a scroll container (`overflow` other than `visible` or
//! `clip`).
//!
//! A scroll container's lines are not its parent's. CSS 2.1 §10.8.1 takes an
//! inline-block's baseline from its last in-flow line box; Chrome 148 does not
//! look for that line inside a scroll container. In a block, when the search
//! reaches a block-flow scroll container (the last in-flow block child, one
//! nested in it, or an empty one) it stops there, and the box sits on its
//! bottom margin edge, even if an earlier child has lines. A flex scroll
//! container is passed over. A flex item that is or ends in a scroll
//! container has no baseline, so it is synthesized from the item's bottom
//! edge, and a flex item that IS a scroll container keeps its content's
//! baseline, clamped to its border box (youtube's and lyft's flex buttons
//! hold an `overflow: hidden` text box: `q`, `r`). An inline-level
//! `inline-flex` scroll container is a member of a line, not a block to pass
//! over: its text sets the line's baseline (`s`, `t`; #1801 R2). (Grid is not covered: Chrome reads a grid item's FIRST line there,
//! a separate first-baseline difference.)
//!
//! RustKit read the hidden lines. netflix's FAQ answers are
//! `overflow: hidden; max-height: 0` blocks in an inline-flex column, so the
//! line under the FAQ grew by the answers' hidden height (atlas-impl2's
//! diagnosis, exchange #2819).
//!
//! Each case is a 600 px block holding `x` and the inline box; the block's
//! height is the line's. Expected rows from the pinned Chrome for Testing
//! 148.0.7778.216.

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.top) + ':' + Math.round(r.height);\
    }).join(' ')";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn an_inline_boxs_baseline_skips_the_lines_of_a_scroll_container() {
    let html = concat!(
         "<!doctype html><body style='margin:0;font:16px/18px Helvetica'>",
         "<div id=a style='width:600px'>x<div id=ai style='display:inline-block;width:300px'><div style='overflow:hidden;height:20px'>a<br>b<br>c</div></div></div>",
         "<div id=b style='width:600px'>x<div id=bi style='display:inline-block;width:300px'><div>first</div><div style='overflow:hidden'>a<br>b<br>c</div></div></div>",
         "<div id=c style='width:600px'>x<div id=ci style='display:inline-block;width:300px'><div style='overflow:hidden'>a<br>b</div><div>last</div></div></div>",
         "<div id=d style='width:600px'>x<div id=di style='display:inline-block;width:300px'><div style='overflow:clip;height:20px'>a<br>b<br>c</div></div></div>",
         "<div id=e style='width:600px'>x<div id=ei style='display:inline-block;width:300px'><div style='overflow:auto;max-height:0'>a<br>b</div></div></div>",
         "<div id=f style='width:600px'>x<div id=fi style='display:inline-flex;flex-direction:column;width:300px'><div style='overflow:hidden;max-height:0'>a<br>b</div></div></div>",
         "<div id=g style='width:600px'>x<div id=gi style='display:inline-flex;flex-direction:column;width:300px'><div><div style='overflow:hidden;height:0'>a<br>b</div></div></div></div>",
         "<div id=h style='width:600px'>x<div id=hi style='display:inline-flex;flex-direction:column;width:300px'><div>first</div><div style='overflow:hidden'>a<br>b</div></div></div>",
         "<div id=i style='width:600px'>x<div id=ii style='display:inline-block;width:300px'><div><div style='overflow:hidden;height:20px'>a<br>b</div></div></div></div>",
         "<div id=j style='width:600px'>x<div id=ji style='display:inline-block;width:300px'><div style='overflow:hidden;height:20px'>a<br>b</div><div style='position:absolute'>abs</div></div></div>",
         "<div id=k style='width:600px'>x<div id=ki style='display:inline-block;width:300px'><div style='overflow:hidden;height:20px;float:left'>a<br>b</div>t</div></div>",
         "<div id=l style='width:600px'>x<div id=li style='display:inline-block;width:300px'><div style='display:inline-block;overflow:hidden;height:20px'>a<br>b</div></div></div>",
         "<div id=n style='width:600px'>x<div id=ni style='display:inline-block;width:300px'><div>first</div><div><div style='overflow:hidden;height:20px'>a<br>b</div></div></div></div>",
         "<div id=o style='width:600px'>x<div id=oi style='display:inline-block;width:300px'><div>first</div><div style='overflow:hidden;height:0'></div></div></div>",
         "<div id=p style='width:600px'>x<div id=pi style='display:inline-block;width:300px'><div>first</div><div style='overflow:hidden;height:20px;display:flex'>a</div></div></div>",
         "<div id=q style='width:600px'>x<div id=qi style='display:inline-block'><div style='display:flex'><div style='display:flex;line-height:40px;font-size:14px'><div style='overflow:hidden'><span>Skip navigation</span></div></div></div></div></div>",
         "<div id=r style='width:600px'>x<a id=ri style='display:inline-flex;padding:5px 0'><span style='display:flex'><span style='display:flow-root;overflow:hidden;line-height:22px'><span>Lyft driver app</span></span></span></a></div>",
         "<div id=s style='width:600px'>x<div id=si style='display:inline-block'><a style='display:inline-flex;overflow:hidden;padding:4px 8px'>Sponsor</a></div></div>",
         "<div id=t style='width:600px'>x<div id=ti style='display:inline-block'><div>first</div><a style='display:inline-flex;overflow:hidden'>Go</a></div></div>",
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
        "a:0:24 ai:0:20 b:24:76 bi:24:72 c:100:54 ci:100:54 d:154:54 di:154:20 \
         e:208:18 ei:222:0 f:226:18 fi:240:0 g:244:18 gi:258:0 h:262:54 hi:262:54 \
         i:316:24 ii:316:20 j:340:24 ji:340:20 k:364:20 ki:364:20 l:384:24 li:384:24 \
         n:408:42 ni:408:38 o:450:22 oi:450:18 p:472:38 pi:472:38 \
         q:510:40 qi:510:40 r:550:32 ri:550:32 \
         s:582:26 si:582:26 t:608:36 ti:608:36"
    );
}
