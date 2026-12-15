//! DOM-NODE-TABLE: a native handle made with a prototype has the shared shape `Object.create(proto)`
//! gives, so a property read site that sees many handles of one prototype hits its inline cache.
//! With a unique shape per handle (Boa's `from_proto_and_data`) every new wrapper missed: #1561's
//! off-page node wrappers kept Speedometer's chartjs about 12% slower in the full suite.
//! Counted with the vm-stats counters, switched on for this process (one test in this file).
//!
//! Runs in `cargo test -p rustkit-js` (CI and the batch gate).

use rustkit_js::{JsRuntime, JsValue};

#[test]
fn handles_of_one_prototype_share_a_shape_and_hit_the_read_sites_cache() {
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().expect("runtime");
    rt.register_handle_function("__handle", 2, Box::new(|_| Some(Box::new(0u32))))
        .expect("register");
    // 200 handles of one prototype, each read once at one site (`o.zq7` in `f`), the first read
    // before the count so the site is warm.
    rt.evaluate_script(
        "var P = { zq7: 1 };\
         var f = function (o) { return o.zq7 };\
         var hs = []; for (var i = 0; i < 200; i++) hs.push(__handle(i, P));\
         f(hs[0]);",
    )
    .unwrap();
    let misses_before = misses("zq7");
    let got = rt
        .evaluate_script("var s = 0; for (var j = 1; j < 200; j++) s = s + f(hs[j]); String(s)")
        .unwrap();
    let missed = misses("zq7") - misses_before;
    assert!(matches!(&got, JsValue::String(s) if s == "199"), "{got:?}");
    assert!(missed <= 2, "199 reads of handles of one prototype missed the cache {missed} times");
    // A handle is still its prototype's object.
    let proto = rt.evaluate_script("String(Object.getPrototypeOf(hs[5]) === P)").unwrap();
    assert!(matches!(&proto, JsValue::String(s) if s == "true"), "{proto:?}");
}

/// The report's miss count for property `name` (every site and receiver kind).
fn misses(name: &str) -> u64 {
    rustkit_js::vm_stats_report()
        .lines()
        .filter(|l| l.split_whitespace().nth(2) == Some(name))
        .filter_map(|l| l.split_whitespace().last()?.parse::<u64>().ok())
        .sum()
}
