//! INLINE-CACHE (JS speed track S0-3), HIWAVE PATCH (ic-mono-write): a property WRITE site that has
//! seen one shape answers a hit on an own data property with one address compare, as a read site
//! does (`ic_mono_hit.rs`), instead of walking its entry list (a weak upgrade per entry) on every
//! write: an own-property write hit was 5.4x V8 Ignition on develop a6500714 (jsbench micro
//! prop_write_hit, a Linux lane machine). The count is the vm-stats list-lookup counter, switched on for this
//! process: one test in this file (the counter is per process). Runs in `cargo test -p rustkit-js`.

use rustkit_js::{JsRuntime, JsValue};

#[test]
fn a_monomorphic_write_site_answers_hits_without_its_entry_list() {
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // One write site: `o.x = v` in `w`. `run` passes everything in, so no other site looks a name up.
    rt.evaluate_script(
        "var w = function (o, v) { o.x = v };\
         var run = function (g, o, n) { for (var i = 1; i < n; i++) g(o, i); return o.x };\
         w({ x: 0, y: 0 }, 0);",
    )
    .unwrap();
    let before = rustkit_js::vm_stats_ic_list_lookups();
    let got = rt.evaluate_script("String(run(w, { x: 0, y: 0 }, 1000))").unwrap();
    let walked = rustkit_js::vm_stats_ic_list_lookups() - before;
    assert!(matches!(&got, JsValue::String(s) if s == "999"), "{got:?}");
    // The measured script's own lookups walk the list too: the globals `String`, `run` and `w`, and
    // `run`'s final read of `o.x` (4, the same at 3000 writes). Every write walked it before (1003).
    assert!(walked <= 6, "999 monomorphic write hits walked the entry list {walked} times");
}
