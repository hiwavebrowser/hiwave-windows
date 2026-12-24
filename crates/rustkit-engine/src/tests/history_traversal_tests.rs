//! Engine-level contract for go_back / go_forward / reload.
//!
//! The full round trip (load A, load B, go_back lands on A) requires the
//! network and lives at the core layer, where the NSM tests drive
//! start/commit/finish directly. What the ENGINE owns — and what these
//! pin — is the edge contract: traversal on a view with nowhere to go is
//! Ok(false), never an error and never a panic, because mashing Back on
//! the first page is a user gesture, not a fault.
use super::*;

fn engine_with_view() -> (Engine, EngineViewId) {
    let mut e = Engine::new(EngineConfig::default()).expect("engine");
    let id = e
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("headless view");
    (e, id)
}

#[tokio::test]
async fn back_on_a_fresh_view_is_a_quiet_no_op() {
    let (mut e, id) = engine_with_view();
    assert!(!e.go_back(id).await.unwrap());
}

#[tokio::test]
async fn forward_on_a_fresh_view_is_a_quiet_no_op() {
    let (mut e, id) = engine_with_view();
    assert!(!e.go_forward(id).await.unwrap());
}

#[tokio::test]
async fn reload_with_no_history_is_a_quiet_no_op() {
    let (mut e, id) = engine_with_view();
    assert!(!e.reload(id).await.unwrap());
}

#[tokio::test]
async fn traversal_on_a_missing_view_is_an_error_not_a_panic() {
    let (mut e, _id) = engine_with_view();
    let ghost = EngineViewId::new();
    assert!(e.go_back(ghost).await.is_err());
    assert!(e.go_forward(ghost).await.is_err());
    assert!(e.reload(ghost).await.is_err());
}

/// NON-VACUITY: prove the no-op result is reachable as TRUE too — after
/// load_html (which pushes about:blank... no, load_html does not push) —
/// instead: reload becomes Ok(true)-capable once history has an entry.
/// We seed history through the NSM directly, no network.
#[tokio::test]
async fn reload_fires_once_history_has_an_entry() {
    let (mut e, id) = engine_with_view();
    // Seed one committed entry through the canonical stack.
    {
        let view = e.views.get_mut(&id).unwrap();
        let url = Url::parse("https://seeded.example/").unwrap();
        view.navigation.start_navigation(
            rustkit_core::NavigationRequest::new(url)).unwrap();
        view.navigation.commit_navigation().unwrap();
        view.navigation.finish_navigation().unwrap();
    }
    // Reload now attempts a real load of the seeded URL. The fetch will
    // fail (no such host in tests) — the CONTRACT here is only that the
    // engine took the Ok(true) path, i.e. it found an entry and tried.
    let r = e.reload(id).await;
    assert!(
        !matches!(r, Ok(false)),
        "with history present, reload must not report nothing-to-do"
    );
}
