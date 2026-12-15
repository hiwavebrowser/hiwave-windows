//! JIT plan S0 item 3, HIWAVE PATCH (ic-hit-handle): a `GetPropertyByName` cache hit on a
//! data property reads the receiver straight from its register. Before, every read cloned the
//! register first (an object reference-count increment and decrement) and only then looked at
//! the cache. The count is the vm-stats handle-clone counter, on for this process; keep this the
//! only test in this binary (the counters are per process). Runs in rustkit-js's integration
//! tests.

use rustkit_js::{JsRuntime, JsValue};

#[test]
fn a_data_hit_does_not_clone_the_receiver() {
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // Four read sites, one per kind of hit, all data properties:
    // - `o.x`: own, the site's one shape (the monomorphic entry);
    // - `o.m`: one prototype level up, read as data (the monomorphic entry, prototype slot);
    // - `q.y`: own, two shapes at the site (`a` and `b` alternate: the entry list);
    // - `o.d`: two prototype levels up (the deep entry).
    // Warm all four first so the counted run is all hits.
    rt.evaluate_script(
        "function G() {} G.prototype.d = 4;\
         function P() { this.x = 1 } P.prototype = new G(); P.prototype.m = 2;\
         var o = new P(); var a = { y: 3 }; var b = { z: 0, y: 3 };\
         var run = function (n) { var s = 0; for (var i = 0; i < n; i++) { var q = i % 2 ? a : b; s = s + o.x + o.m + q.y + o.d } return s };\
         run(4);",
    )
    .unwrap();
    let before = rustkit_js::vm_stats_get_by_name_handle_clones();
    let got = rt.evaluate_script("String(run(1000))").unwrap();
    let clones = rustkit_js::vm_stats_get_by_name_handle_clones() - before;
    assert!(matches!(&got, JsValue::String(s) if s == "10000"), "{got:?}");
    // 4000 hits. The few left are the script's own reads outside the loop.
    assert!(clones <= 4, "4000 data hits cloned the receiver {clones} times");
}
