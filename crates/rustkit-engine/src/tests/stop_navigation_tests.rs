//! STOP: cancel an in-flight navigation.
//!
//! The load path is an `async fn` holding `&mut self`, so there is no task
//! to abort. A load captures its `nav_id` before its first await and
//! re-checks it, and the view's cancel watermark, after every await;
//! `stop` cancels it, and the stale load abandons without touching view
//! state (M3b; the cross-thread cases are in `load_cancel_tests`).
//!
//! These tests pin the CONTRACT, not the mechanism, so a future switch to
//! a real cancel token does not have to rewrite them.
use super::*;

fn engine_with_view() -> (Engine, EngineViewId) {
    let mut e = Engine::new(EngineConfig::default()).expect("engine");
    let id = e
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("headless view");
    (e, id)
}

/// Stopping a view that exists reports success and is idempotent — a user
/// mashing Stop on an idle page must not error.
#[test]
fn stop_is_safe_and_idempotent_on_an_idle_view() {
    let (mut e, id) = engine_with_view();
    assert!(e.stop(id), "first stop");
    assert!(e.stop(id), "second stop");
    assert!(e.stop(id), "third stop");
}

/// Idle Stop must not emit `NavigationFailed { "stopped" }` — UI listeners
/// must not see "stopped" spam from a Stop mash on a settled page.
#[test]
fn stop_on_an_idle_view_emits_no_navigation_failed() {
    let (mut e, id) = engine_with_view();
    let mut rx = e.take_event_receiver().expect("event receiver");
    assert!(e.stop(id));
    let seen: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        !seen
            .iter()
            .any(|ev| matches!(ev, EngineEvent::NavigationFailed { .. })),
        "idle Stop must not fail a navigation: {seen:?}"
    );
}

/// #727 / #701: Stop on a load that yielded with its tail still open
/// fails as `"stopped"`, drops the tail so `load` never fires, and
/// leaves the committed document runnable.
#[test]
fn stop_on_a_yielded_load_fails_as_stopped_and_drops_the_tail() {
    use crate::error_page_script_tests::serve;
    fn held(
        path: &str,
        _: &str,
    ) -> (
        u16,
        &'static str,
        Vec<(&'static str, &'static str)>,
        String,
    ) {
        match path {
            "/slow.js" => {
                std::thread::sleep(std::time::Duration::from_millis(3_000));
                (200, "text/javascript", vec![], "window.__slow = 1;".into())
            }
            _ => (
                200,
                "text/html",
                vec![],
                r#"<html><body><p id="t">shown</p><script>
var s = document.createElement('script');
s.src = '/slow.js';
document.head.appendChild(s);
</script></body></html>"#
                    .into(),
            ),
        }
    }
    let server = serve(held);
    let (mut e, id) = engine_with_view();
    let mut rx = e.take_event_receiver().expect("event receiver");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let yielded = rt
        .block_on(e.load_url_yielding(id, server.url("/")))
        .expect("load");
    assert_eq!(yielded, LoadYield::Yielded, "the slow script is still out");
    assert!(
        e.views[&id].load_tail.is_some(),
        "Stop's product path needs an open tail"
    );
    let _ = std::iter::from_fn(|| rx.try_recv().ok()).count();
    assert!(e.stop(id));
    assert!(
        e.views[&id].load_tail.is_none(),
        "Stop must drop the yielded tail"
    );
    let seen: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        seen.iter().any(|ev| matches!(
            ev,
            EngineEvent::NavigationFailed { error, .. } if error == "stopped"
        )),
        "yielded-load Stop must fail as stopped: {seen:?}"
    );
    // Engine::stop raises ALL so an interrupted script can unwind;
    // PageCmd::Stop clears it afterwards. Mirror that so the document
    // is runnable again.
    e.view_control(id).expect("control").clear_all();
    let text = e
        .views[&id]
        .document
        .as_ref()
        .and_then(|doc| doc.get_element_by_id("t"))
        .map(|n| n.text_content())
        .unwrap_or_default();
    assert_eq!(text, "shown", "the committed document stays on screen");
    assert_eq!(
        e.execute_script(id, "1 + 1").expect("script runs after clear_all"),
        "Number(2.0)"
    );
}

/// Stopping a view that does not exist is false, not a panic.
#[test]
fn stop_on_a_missing_view_is_false_not_a_panic() {
    let (mut e, _id) = engine_with_view();
    assert!(!e.stop(EngineViewId::new()));
}

/// THE PRODUCT: after a stop, a navigation that captured the earlier
/// generation is superseded and must abandon.
#[test]
fn a_stop_supersedes_an_in_flight_navigation() {
    let (mut e, id) = engine_with_view();
    // Simulate a load that captured its generation before awaiting.
    let captured = e.bump_nav_generation_for_test(id);
    assert!(!e.nav_superseded(id, captured), "not stale before stop");
    e.stop(id);
    assert!(e.nav_superseded(id, captured), "MUST be stale after stop");
}

/// A NEWER NAVIGATION also supersedes an older one. Without this, two
/// rapid navigations race and the slower response wins — the classic
/// back-button-shows-the-wrong-page defect.
#[test]
fn a_newer_navigation_supersedes_an_older_one() {
    let (mut e, id) = engine_with_view();
    let first = e.bump_nav_generation_for_test(id);
    let second = e.bump_nav_generation_for_test(id);
    assert_ne!(first, second);
    assert!(e.nav_superseded(id, first), "older load must be stale");
    assert!(!e.nav_superseded(id, second), "newest load must be live");
}

/// A vanished view counts as superseded — the alternative is writing into
/// a view that no longer exists.
#[test]
fn a_destroyed_view_supersedes_its_own_in_flight_load() {
    let (mut e, id) = engine_with_view();
    let g = e.bump_nav_generation_for_test(id);
    e.destroy_view(id).ok();
    assert!(e.nav_superseded(id, g));
}

/// NON-VACUITY: the helper must actually move the counter, or every test
/// above passes against a no-op.
#[test]
fn the_generation_actually_advances() {
    let (mut e, id) = engine_with_view();
    let a = e.bump_nav_generation_for_test(id);
    let b = e.bump_nav_generation_for_test(id);
    assert_eq!(b, a + 1, "generation must advance by one");
}
