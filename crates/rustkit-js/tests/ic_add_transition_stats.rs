//! IC-ADD-TRANSITION (Athena's VM-counter profile, 2026-12-01): a constructor's property adds hit the
//! inline cache. Upstream marks every add NOT_CACHEABLE (the name is not own, and the data-descriptor
//! branch of OrdinarySet marks the slot uncacheable whenever holder != receiver), so each add walks
//! the whole [[Set]] path: React's FiberNode fields, descriptor objects, Handlebars' frames and our own
//! wrapper records ran hundreds of thousands of uncacheable adds per workload. Here 1000 constructions
//! of an object with two adds: each name may miss a handful of times (the first fills), never per
//! construction.
//!
//! The VM counters are read once per process, so this is the only test in its binary and sets the
//! flag first. Runs in `cargo test -p rustkit-js` (CI and the batch).

use rustkit_js::{JsRuntime, vm_stats_report};

fn misses(report: &str, name: &str) -> u64 {
    report
        .lines()
        .filter(|l| l.contains("SetPropertyByName") && l.split_whitespace().any(|w| w == name))
        .filter_map(|l| l.split_whitespace().last().and_then(|n| n.parse::<u64>().ok()))
        .sum()
}

#[test]
fn a_constructors_adds_hit_the_inline_cache() {
    assert_eq!(
        std::env::var_os("RUSTKIT_VM_STATS"),
        None,
        "run this test without the flag in the environment"
    );
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script("function C(a) { this.pAdd = a; this.qAdd = a + 1; } for (var j = 0; j < 1000; j++) new C(j); 1")
        .unwrap();
    let report = vm_stats_report();
    let (p, q) = (misses(&report, "pAdd"), misses(&report, "qAdd"));
    assert!(
        p < 20 && q < 20,
        "adds missed the cache: pAdd {p}, qAdd {q} of 1000 each\n{report}"
    );
}
