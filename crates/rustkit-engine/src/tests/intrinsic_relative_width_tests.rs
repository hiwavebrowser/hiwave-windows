//! An intrinsic width (shrink-to-fit, a flex item's content size) over a
//! child whose `width` is `rem`, `em`, `vw` or `calc()`. Only a `px` width
//! counted: the others fell through to the child's text, so netflix's
//! Trending Now cards (`width: 11.25rem` inside a `<button>` in a flex row)
//! were as wide as the word "Collect" and overlapped (the owner's hand test
//! 12-06). Both the max-content and the min-content estimates had the hole.
//!
//! Expected rows from the pinned Chrome for Testing 148.0.7778.216.

use super::*;

const BOXES: &str = "Array.prototype.map.call(document.querySelectorAll('[id]'), function (e) {\
    var r = e.getBoundingClientRect();\
    return e.id + ':' + Math.round(r.left) + ':' + Math.round(r.top) + ':' + Math.round(r.width) + ':' + Math.round(r.height);\
    }).join(' ')";

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_relative_child_width_sizes_its_shrink_to_fit_parent_as_in_chrome() {
    let html = "<!doctype html><body style='margin:0'>\
        <div style='display:flex'><div id=g><div style='width:11.25rem;height:10px'>ab</div></div></div>\
        <div style='display:flex'><div id=h><div style='width:180px;height:10px'>ab</div></div></div>\
        <div style='display:flex'><div id=i><div style='width:10vw;height:10px'>ab</div></div></div>\
        <div style='display:flex;font-size:20px'><div id=j><div style='width:9em;height:10px'>ab</div></div></div>\
        <div style='display:flex'><div id=k><div style='width:calc(10rem + 20px);height:10px'>ab</div></div></div>\
        <div style='display:flex'><div id=l><div style='width:5rem;padding:0 5px;height:10px'>ab</div></div></div>\
        <ul style='display:flex;margin:0;padding:0;list-style:none'><li style='display:flex;flex-shrink:0;padding:0 22px'>\
        <button id=m style='display:block;position:relative;padding:0;border:none'>\
        <div style='position:relative;width:11.25rem;height:15.75rem'>Collect</div></button></li></ul>\
        <div id=f style='float:left'><div style='width:11.25rem;height:10px'>ab</div></div>";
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
        "g:0:0:180:10 h:0:10:180:10 i:0:20:128:10 j:0:30:180:10 k:0:40:180:10 \
         l:0:50:90:10 m:22:60:180:252 f:0:312:180:10"
    );
}
