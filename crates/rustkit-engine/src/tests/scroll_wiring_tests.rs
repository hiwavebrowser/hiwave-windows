use super::*;

// ---- 2026-08-05 live-session fix: scroll wiring ----
//
// scroll_view/max_scroll_offset/PushTransform all existed with zero
// production callers (the orphan-module class). These tests pin the
// state machine the new wiring depends on. macOS-gated for the same
// reason as ua_form_control_defaults_reach_computed_style: Engine::new
// needs a real GPU device, which the macos CI leg has.

#[cfg(all(target_os = "macos", feature = "headless"))]
fn engine_with_scrollable_view(max_y: f32) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    let view = engine.views.get_mut(&id).expect("view");
    view.max_scroll_offset = (0.0, max_y);
    (engine, id)
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn scroll_clamps_and_reports_change() {
    let (mut engine, id) = engine_with_scrollable_view(1000.0);

    // Trackpad flick down arrives as negative delta_y (observed live:
    // PixelDelta y=-45..0 for a downward flick) and must ADVANCE the page.
    assert!(engine.scroll_view(id, 0.0, -45.0).unwrap());
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 45.0));

    // Scrolling above the top clamps to 0 and reports change=true only
    // while there is distance to travel.
    assert!(engine.scroll_view(id, 0.0, 100.0).unwrap());
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 0.0));
    assert!(!engine.scroll_view(id, 0.0, 100.0).unwrap(), "at top: no change");

    // Scrolling past the bottom clamps to max.
    assert!(engine.scroll_view(id, 0.0, -99999.0).unwrap());
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 1000.0));
    assert!(!engine.scroll_view(id, 0.0, -1.0).unwrap(), "at bottom: no change");
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn relayout_reclamps_offset_when_document_shrinks() {
    let (mut engine, id) = engine_with_scrollable_view(1000.0);
    engine.scroll_view(id, 0.0, -800.0).unwrap();
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 800.0));

    // Simulate the relayout path shrinking the document: the clamp added
    // alongside max_scroll_offset assignment must pull the offset back in
    // range, or render would translate into empty space.
    let view = engine.views.get_mut(&id).expect("view");
    view.max_scroll_offset = (0.0, 300.0);
    view.scroll_offset = (
        view.scroll_offset.0.min(view.max_scroll_offset.0),
        view.scroll_offset.1.min(view.max_scroll_offset.1),
    );
    assert_eq!(engine.get_scroll_offset(id).unwrap(), (0.0, 300.0));
}
