//! P4 work counters part 2 (perf-measurement track, owner 2026-12-02): with `RUSTKIT_WORK_COUNTERS=1`
//! the garbage collector's work is counted per thread: allocations, the bytes they took,
//! collections, and what the collections kept. The same script allocates the same objects of the
//! same sizes on every run and on any machine, so a gate can compare them. A leak shows in what
//! survives the collections (the bytes each one kept, and the most any one kept), not in what is
//! allocated. The flag is read once per process, so this is the only test in its binary and sets
//! it first.
//!
//! Runs in: `cargo test -p rustkit-js --test work_counters_gc` (the rustkit-js suite, gate stage 1).

use rustkit_js::{gc_final_live_bytes, gc_work, vm_stats_report, GcWork, JsRuntime};

fn work_for(rt: &mut JsRuntime, n: u32) -> GcWork {
    let before = gc_work().expect("counting is on");
    rt.evaluate_script(&format!(
        "(function () {{ var a = []; for (var i = 0; i < {n}; i++) {{ a.push({{ i: i }}); }} return a.length; }})()"
    ))
    .unwrap();
    gc_work().expect("counting is on").since(&before)
}

#[test]
fn gc_allocations_and_collections_count_the_same_work_the_same() {
    assert_eq!(
        std::env::var_os("RUSTKIT_WORK_COUNTERS"),
        None,
        "run this test without the flag in the environment"
    );
    assert_eq!(
        std::env::var_os("RUSTKIT_VM_STATS"),
        None,
        "run this test without vm-stats on"
    );
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_WORK_COUNTERS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // The first run compiles the function and makes its shapes; the next two are the steady state.
    work_for(&mut rt, 1_000);
    let a = work_for(&mut rt, 1_000);
    let b = work_for(&mut rt, 1_000);
    let c = work_for(&mut rt, 2_000);
    assert_eq!(a, b, "the same script counted {a:?} then {b:?}");
    // One object per iteration at least, each at least a pointer wide.
    assert!(a.allocations >= 1_000, "1,000 objects counted only {a:?}");
    assert!(a.allocated_bytes >= 8 * a.allocations, "{a:?}");
    assert!(
        c.allocations >= a.allocations + 1_000,
        "twice the objects counted {c:?} against {a:?}"
    );
    // A forced collection is one collection, and allocates nothing.
    let before = gc_work().unwrap();
    boa_gc::force_collect();
    let d = gc_work().unwrap().since(&before);
    assert_eq!(
        (d.allocations, d.allocated_bytes, d.collections),
        (0, 0, 1),
        "a forced collection: {d:?}"
    );
    // What a collection keeps is counted: 5,000 objects held across a collection survive it, and
    // once dropped the next collection keeps less.
    rt.evaluate_script(
        "globalThis.kept = []; for (var i = 0; i < 5000; i++) kept.push({ i: i }); 0",
    )
    .unwrap();
    let before = gc_work().unwrap();
    boa_gc::force_collect();
    let held = gc_work().unwrap().since(&before);
    assert!(
        held.survivor_bytes >= 8 * 5_000,
        "the kept objects survived: {held:?}"
    );
    assert!(
        held.peak_survivor_bytes >= held.survivor_bytes,
        "the peak is the largest survivor heap: {held:?}"
    );
    rt.evaluate_script("globalThis.kept = null; 0").unwrap();
    let before = gc_work().unwrap();
    boa_gc::force_collect();
    let freed = gc_work().unwrap().since(&before);
    assert!(
        freed.survivor_bytes + 8 * 5_000 <= held.survivor_bytes,
        "dropped, they no longer survive: {freed:?} after {held:?}"
    );
    assert_eq!(
        freed.peak_survivor_bytes, held.peak_survivor_bytes,
        "the peak is a maximum, not a difference"
    );
    // The final collection: the live heap now, more while 5,000 objects are kept than after.
    rt.evaluate_script(
        "globalThis.kept = []; for (var i = 0; i < 5000; i++) kept.push({ i: i }); 0",
    )
    .unwrap();
    let live_held = gc_final_live_bytes().expect("counting is on");
    rt.evaluate_script("globalThis.kept = null; 0").unwrap();
    let live_freed = gc_final_live_bytes().expect("counting is on");
    assert!(
        live_held >= live_freed + 8 * 5_000,
        "kept {live_held}, then {live_freed}"
    );
    assert_eq!(
        vm_stats_report(),
        "",
        "the work counters must not turn on the vm-stats report"
    );
}
