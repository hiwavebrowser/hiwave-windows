//! ClearKeptObjects at the end of each turn (WEAKREF-KEEP-LIST): a `WeakRef`
//! target the script read with `deref()` is kept alive only until the turn
//! ends, then a collection can take it, as in every browser (HTML's
//! "perform a microtask checkpoint" step 5 calls ClearKeptObjects).
//! Runs in `cargo test -p rustkit-js` (CI and the batch gate).

use rustkit_js::{JsRuntime, JsValue};

fn collect() {
    boa_gc::force_collect();
    boa_gc::force_collect();
}

fn gone(rt: &mut JsRuntime) -> bool {
    matches!(rt.evaluate_script("__w.deref() === undefined"), Ok(JsValue::Boolean(true)))
}

const MAKE: &str = "globalThis.__w = (function () { var o = { n: 1 }; var w = new WeakRef(o); w.deref(); return w; })();";

/// A script turn that read the target, then a collection between turns.
#[test]
fn a_target_read_in_a_script_turn_is_collectable_after_it() {
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script(MAKE).unwrap();
    collect();
    assert!(gone(&mut rt), "the target outlived the turn that read it");
}

/// The same through a kept function (how a host calls a page's callback).
#[test]
fn a_target_read_in_a_host_callback_is_collectable_after_it() {
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script("globalThis.__make = function () { globalThis.__w = (function () { var o = { n: 1 }; var w = new WeakRef(o); w.deref(); return w; })(); };")
        .unwrap();
    let make = rt.keep_function("__make").unwrap();
    rt.call_kept(make, &[]).unwrap();
    collect();
    assert!(gone(&mut rt), "the target outlived the callback that read it");
}

/// Read in a microtask, then the job queue drained.
#[test]
fn a_target_read_in_a_microtask_is_collectable_after_the_drain() {
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script("globalThis.__w = (function () { var o = { n: 1 }; return new WeakRef(o); })(); Promise.resolve().then(function () { __w.deref(); });")
        .unwrap();
    rt.run_jobs().unwrap();
    collect();
    assert!(gone(&mut rt), "the target outlived the microtask that read it");
}
