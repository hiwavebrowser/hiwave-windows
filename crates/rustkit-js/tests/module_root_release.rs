//! REALM-RETAINED: a dropped realm that ran a module root (`<script type=module>`) is collected.
//!
//! When the runtime tracks rejections (the engine turns it on for `unhandledrejection` events and
//! error reports), a module root's load and evaluation promises are the engine's own and are put on
//! the tracker's "never report" list (`RejectionHooks::forget`). That list held the promises strongly,
//! was not keyed by realm, and `drop_realm` did not touch it, so a frame that ran a module script
//! kept its realm (its global, its intrinsics, the document the host keeps on it) for as long as
//! the entry stayed: up to 1024 entries. On Speedometer 3.1 that list was the root of most of the
//! frames still alive after a forced collection (a Linux lane machine, 2026-12-01: clearing it on `drop_realm`
//! took the realms reachable at the end of iteration 2 from 18 to 2; a root walk had named a
//! `Promise` with one handle outside the heap).
//!
//! The probe is #1558's (`realm_release.rs`): a native registered in the realm owns an `Rc` token,
//! dropped only when the realm is collected. Runs in `cargo test -p rustkit-js` (CI and the batch).

use rustkit_js::{JsRuntime, JsValue, ModuleState, RealmId};
use std::rc::{Rc, Weak};

fn collect() {
    boa_gc::force_collect();
    boa_gc::force_collect();
}

/// A child realm with a token-owning native that runs a module root to completion; the realm and
/// the weak handle to its token.
fn realm_ran_module(rt: &mut JsRuntime) -> (RealmId, Weak<()>) {
    let realm = rt.create_realm().expect("realm");
    let outer = rt.enter_realm(realm);
    let token = Rc::new(());
    let probe = Rc::downgrade(&token);
    rt.register_host_function(
        "__realmToken",
        0,
        Box::new(move |_| {
            let _ = &token;
            JsValue::Undefined
        }),
    )
    .expect("native");
    let handle = rt
        .begin_module(
            "https://site.test/page/root.js",
            "export const a = 1; globalThis.ran = 'yes';",
        )
        .expect("begin_module");
    let mut state = rt.poll_module(&handle);
    for _ in 0..10 {
        if matches!(state, ModuleState::Done) {
            break;
        }
        state = rt.poll_module(&handle);
    }
    assert!(matches!(state, ModuleState::Done), "{state:?}");
    assert!(matches!(rt.evaluate_script("globalThis.ran"), Ok(JsValue::String(s)) if s == "yes"));
    rt.enter_realm(outer);
    (realm, probe)
}

#[test]
fn a_dropped_realm_that_ran_a_module_root_is_collected_with_rejection_events_on() {
    let mut rt = JsRuntime::new().expect("runtime");
    rt.set_rejection_events(true);
    let (realm, probe) = realm_ran_module(&mut rt);
    assert!(rt.drop_realm(realm));
    collect();
    assert!(
        probe.upgrade().is_none(),
        "the realm is still alive after a collection"
    );
}

/// The control: tracking off, so nothing is put on the list. Green before the fix.
#[test]
fn a_dropped_realm_that_ran_a_module_root_is_collected_with_rejection_events_off() {
    let mut rt = JsRuntime::new().expect("runtime");
    let (realm, probe) = realm_ran_module(&mut rt);
    assert!(rt.drop_realm(realm));
    collect();
    assert!(
        probe.upgrade().is_none(),
        "the realm is still alive after a collection"
    );
}

/// A child realm with a module root waiting on `./missing.js` (its load promise is on the "never
/// report" list, for this realm).
fn realm_waiting_on_missing(rt: &mut JsRuntime, name: &str) -> (RealmId, rustkit_js::ModuleHandle) {
    let realm = rt.create_realm().expect("realm");
    let outer = rt.enter_realm(realm);
    let handle = rt
        .begin_module(
            &format!("https://site.test/{name}/root.js"),
            "import './missing.js';",
        )
        .expect("begin_module");
    assert!(matches!(rt.poll_module(&handle), ModuleState::Loading));
    rt.enter_realm(outer);
    (realm, handle)
}

/// Retention check (Atlas, #1572): dropping a realm that is still loading a module root does not
/// turn the engine's own promises into page rejections. Realm A is dropped while its root waits on
/// an import: the loader cancels A's wait and A's load promise rejects ("Module fetch cancelled").
/// Realm B's import then fails. Neither is an unhandled rejection: both are the engine's own. (The
/// first version of this fix keyed the "never report" list by realm and cleared A's entries with
/// A, so A's cancellation came out as an unhandled rejection; this test caught it.)
#[test]
fn dropping_one_realm_keeps_another_realms_engine_promises_unreported() {
    let mut rt = JsRuntime::new().expect("runtime");
    rt.set_error_reports(true, true);
    let (a, _) = realm_waiting_on_missing(&mut rt, "a");
    let (b, handle_b) = realm_waiting_on_missing(&mut rt, "b");
    let mut asked = rt.take_module_requests();
    asked.sort();
    assert_eq!(
        asked,
        vec![
            "https://site.test/a/missing.js",
            "https://site.test/b/missing.js"
        ]
    );
    assert!(rt.drop_realm(a));
    rt.supply_module("https://site.test/b/missing.js", Err("status 404".into()));
    let outer = rt.enter_realm(b);
    assert!(matches!(rt.poll_module(&handle_b), ModuleState::Failed(_)));
    rt.run_jobs().ok();
    rt.enter_realm(outer);
    let rejections: Vec<_> = rt
        .take_error_reports()
        .into_iter()
        .filter(|r| r.rejection)
        .collect();
    assert!(
        rejections.is_empty(),
        "the engine's own promise was reported: {rejections:?}"
    );
}

/// Retention check (Atlas, #1572): after another realm is dropped, a page promise rejected with no
/// handler in a live realm is still reported.
#[test]
fn a_page_rejection_in_a_live_realm_is_still_reported_after_another_realm_is_dropped() {
    let mut rt = JsRuntime::new().expect("runtime");
    rt.set_error_reports(true, true);
    let (a, _) = realm_ran_module(&mut rt);
    let b = rt.create_realm().expect("realm");
    assert!(rt.drop_realm(a));
    let outer = rt.enter_realm(b);
    rt.evaluate_script("Promise.reject(new TypeError('late rejection')); 1")
        .expect("script");
    rt.run_jobs().ok();
    rt.enter_realm(outer);
    let rejections: Vec<_> = rt
        .take_error_reports()
        .into_iter()
        .filter(|r| r.rejection)
        .collect();
    assert_eq!(rejections.len(), 1, "{rejections:?}");
    assert_eq!(rejections[0].name, Some("TypeError"));
    assert_eq!(rejections[0].message.as_deref(), Some("late rejection"));
}
