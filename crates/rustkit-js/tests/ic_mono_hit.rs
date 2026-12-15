//! INLINE-CACHE (JS speed track S0-3), HIWAVE PATCH (ic-mono): a property read site that has seen
//! one shape answers a hit on that shape with one address compare, not its entry list. The list
//! walk upgraded a weak shape per entry and cloned the matched one: on a Linux lane machine a cache hit cost ~365
//! instructions, ~57 of them in `InlineCache::get` (callgrind, 2026-11-30). The count that shows it
//! is the vm-stats list-lookup counter, switched on for this process (one test in this file: the
//! counters are per process).

use rustkit_js::{JsRuntime, JsValue};

#[test]
fn a_monomorphic_read_site_answers_hits_without_its_entry_list() {
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // One read site: `o.x` in `f`. `run` keeps everything else local (its counter, its sum, and `f`
    // passed in, not read from the global object), so no other site looks anything up by name.
    // Each object is new and has the same shape ({x}); the first call fills the site, the rest
    // must hit it without the list, and each must read its own object's x.
    rt.evaluate_script(
        "var f = function (o) { return o.x };\
         var run = function (g, n) { var s = 0; for (var i = 1; i < n; i++) s = s + g({ x: i }); return s };\
         f({ x: 0 });",
    )
    .unwrap();
    let before = rustkit_js::vm_stats_ic_list_lookups();
    let got = rt.evaluate_script("String(run(f, 1000))").unwrap();
    let walked = rustkit_js::vm_stats_ic_list_lookups() - before;
    assert!(matches!(&got, JsValue::String(s) if *s == (999 * 1000 / 2).to_string()), "{got:?}");
    assert!(walked <= 3, "999 monomorphic hits walked the entry list {walked} times");
    // A second shape still misses the one-compare check, fills the list and reads right.
    let other = rt.evaluate_script("f({ y: 1, x: 7 }) + ',' + f({ x: 8 })").unwrap();
    assert!(matches!(&other, JsValue::String(s) if s == "7,8"), "{other:?}");
}
