//! IC-MONO-V2, HIWAVE PATCH (ic-mono-epoch): a monomorphic hit checks its shape's weak reference only
//! after a collection, not on every hit. #1544 checked it on every hit (a dependent load into the
//! weak's box), which on the Mac cost the whole gain of the one-compare check (batch 152). With the
//! GC epoch (vendored boa_gc, `gc-epoch`), a hit is the address compare plus an epoch compare; the
//! weak is checked once after each collection. The count is the vm-stats weak-check counter, on
//! for this process (one test in this file: the counters are per process). Keep it the only test
//! in this binary: the GC epoch is process-wide, so a collection on another test's thread would add
//! weak checks and break the `<= 3` bounds (Prometheus, #1559 nit 3). Runs in rustkit-js's
//! integration tests.

use rustkit_js::{JsRuntime, JsValue};

#[test]
fn a_monomorphic_hit_checks_its_shape_only_after_a_collection() {
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // One read site (`o.x` in `f`); `run` keeps its own state local, as in ic_mono_hit.rs.
    rt.evaluate_script(
        "var f = function (o) { return o.x };\
         var run = function (g, n) { var s = 0; for (var i = 1; i < n; i++) s = s + g({ x: i }); return s };\
         var keep = { x: -1 }; f(keep);",
    )
    .unwrap();
    // 999 hits with no collection in between: no weak checks (a few for the script's own setup).
    let before = rustkit_js::vm_stats_ic_mono_weak_checks();
    let got = rt.evaluate_script("String(run(f, 1000))").unwrap();
    let checks = rustkit_js::vm_stats_ic_mono_weak_checks() - before;
    assert!(matches!(&got, JsValue::String(s) if *s == (999 * 1000 / 2).to_string()), "{got:?}");
    assert!(checks <= 3, "999 hits in one GC epoch checked the shape's weak {checks} times");
    // After a collection the site's shape is still alive (`keep` holds an object of it, so the
    // new objects get the same shape): the next hits check the weak once, keep hitting, and read
    // the right values. (Without `keep` the shape dies with the objects, the next run builds a new
    // one, and the miss path refills the site: no hit-path check at all.)
    boa_gc::force_collect();
    let before = rustkit_js::vm_stats_ic_mono_weak_checks();
    let got = rt.evaluate_script("String(run(f, 1000))").unwrap();
    let checks = rustkit_js::vm_stats_ic_mono_weak_checks() - before;
    assert!(matches!(&got, JsValue::String(s) if *s == (999 * 1000 / 2).to_string()), "{got:?}");
    assert!((1..=3).contains(&checks), "after a collection: {checks} weak checks (want 1-3)");
}
