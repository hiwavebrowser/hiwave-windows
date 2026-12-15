//! Row WINDOW-FRAME-ELEMENT in a loaded page (the bindings' unit tests
//! are in rustkit-bindings `window_frame_element_tests`). Chrome 148, the
//! row's probe: `window.frameElement === null` and `'frameElement' in
//! window` in a top-level browsing context; vk.com's core chunk read the
//! bare name and threw a ReferenceError on HiWave.

use super::*;

#[test]
fn a_top_level_pages_frame_element_is_null() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    engine
        .load_html(
            view,
            "<!doctype html><html><body><script>\
             try { window.__seen = String(frameElement === null) + ' ' + String('frameElement' in window); }\
             catch (e) { window.__seen = 'threw ' + e.name; }</script></body></html>",
        )
        .expect("load_html");
    assert_eq!(engine.execute_script(view, "window.__seen").expect("script"), "String(\"true true\")");
}
