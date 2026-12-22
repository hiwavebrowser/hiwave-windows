//! P4 work counters (perf-measurement track, owner 2026-12-02): with `RUSTKIT_WORK_COUNTERS=1` the
//! interpreter counts the bytecode ops it runs on each thread. The same script counts the same ops
//! on every run and on any machine, so a gate can compare work, not wall-clock time. The counters
//! cost nothing with the flag off (the default run loop does not count), and turning them on does
//! not turn on the vm-stats report. The flag is read once per process, so this is the only test in
//! its binary and sets it first.
//!
//! Runs in: `cargo test -p rustkit-js --test work_counters` (the rustkit-js suite, gate stage 1).

use rustkit_js::{bytecode_ops, vm_stats_report, JsRuntime};

fn ops_for(rt: &mut JsRuntime, n: u32) -> u64 {
    let before = bytecode_ops().expect("counting is on");
    rt.evaluate_script(&format!(
        "(function () {{ var s = 0; for (var i = 0; i < {n}; i++) {{ s += i; }} return s; }})()"
    ))
    .unwrap();
    bytecode_ops().expect("counting is on").wrapping_sub(before)
}

#[test]
fn bytecode_ops_count_the_same_work_the_same() {
    assert_eq!(std::env::var_os("RUSTKIT_WORK_COUNTERS"), None, "run this test without the flag in the environment");
    assert_eq!(std::env::var_os("RUSTKIT_VM_STATS"), None, "run this test without vm-stats on");
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_WORK_COUNTERS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    let a = ops_for(&mut rt, 1_000);
    let b = ops_for(&mut rt, 1_000);
    let c = ops_for(&mut rt, 2_000);
    assert_eq!(a, b, "the same script counted {a} then {b} ops");
    // Each iteration is a compare, an add, an increment and a jump at least.
    assert!(a >= 3_000, "1,000 iterations counted only {a} ops");
    assert!(c >= a + 3_000, "twice the iterations counted {c} against {a}");
    assert_eq!(vm_stats_report(), "", "the work counters must not turn on the vm-stats report");
}
