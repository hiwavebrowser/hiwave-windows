//! INLINE-CACHE (JS speed track S0-1), HIWAVE PATCH (ic-proto-chain): a read found two prototype
//! levels up hits the inline cache (see `ic_proto_chain.rs` for what the cache must still see). The
//! count is the vm-stats `GetPropertyByName` miss counter, switched on for this process. One test in
//! this file: the counter is per process, so a test running beside it would add its own misses.
//! Runs in `cargo test -p rustkit-js` (CI and the batch).

use rustkit_js::{JsRuntime, JsValue};

/// Only the read site under test is inside the loop.
#[test]
fn a_read_two_prototype_levels_up_hits_the_cache() {
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script(
        "class A { m() { return 'a' } } class B extends A {} class C extends B {}\
         var run = function (o, n) { var f; for (var i = 0; i < n; i++) f = o.m; return f };\
         run(new C(), 2);",
    )
    .unwrap();
    let before = rustkit_js::vm_stats_get_by_name_misses();
    let got = rt.evaluate_script("String(run(new C(), 1000)())").unwrap();
    let missed = rustkit_js::vm_stats_get_by_name_misses() - before;
    assert!(matches!(&got, JsValue::String(s) if s == "a"), "{got:?}");
    assert!(missed <= 3, "1000 reads two levels up missed the cache {missed} times");
}

