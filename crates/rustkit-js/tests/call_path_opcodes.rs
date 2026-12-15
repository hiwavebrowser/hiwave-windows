//! CALL-PATH (S0-2): what one call to an empty one-argument function costs, counted in interpreter
//! opcodes (`RUSTKIT_VM_STATS=1`), not timed. The jit_plan micro table (docs/diagnostics/2026-11-15)
//! had it at 13 opcodes a call and ~11.5x V8 Ignition: arguments and `this` went through
//! `PushFromRegister` / `PopIntoRegister`. The count is the opcodes a loop of calls runs less the same
//! loop with no call, per call. The flag is read once per process, so this is the only test in its
//! binary and sets it first. Runs in the rustkit-js crate suite (`cargo test -p rustkit-js`).

use rustkit_js::{vm_stats_report, JsRuntime, JsValue};
use std::collections::BTreeMap;

/// Every opcode the counters list so far on this thread, by name (the report's top 40, which a
/// loop like this one fills).
fn counts() -> (u64, BTreeMap<String, u64>) {
    let report = vm_stats_report();
    let total = report
        .lines()
        .find_map(|l| l.strip_prefix("vm stats: "))
        .unwrap_or_else(|| panic!("no total:\n{report}"))
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let ops = report
        .lines()
        .skip_while(|l| !l.starts_with("opcodes (top"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .map(|l| {
            let mut w = l.split_whitespace();
            (w.next().unwrap().to_string(), w.next().unwrap().parse().unwrap())
        })
        .collect();
    (total, ops)
}

const N: u64 = 10_000;

#[test]
fn an_empty_one_argument_call_runs_few_opcodes() {
    assert_eq!(std::env::var_os("RUSTKIT_VM_STATS"), None, "run this test without the flag in the environment");
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // The jit_plan's micro/call_empty.js and micro/empty_loop.js, as functions.
    rt.evaluate_script(
        "function f(a) { return a; }
         function calls(n) { var s = 0; for (var i = 0; i < n; i++) { s = f(i); } return s; }
         function loop(n) { var s = 0; for (var i = 0; i < n; i++) { s = i; } return s; }
         calls(10); loop(10);",
    )
    .unwrap();
    let mut run = |code: &str| -> (u64, BTreeMap<String, u64>) {
        let (t0, o0) = counts();
        match rt.evaluate_script(code).unwrap() {
            JsValue::Number(_) => {}
            other => panic!("{other:?}"),
        }
        let (t1, o1) = counts();
        let delta = o1.into_iter().map(|(k, v)| { let d = v - o0.get(&k).copied().unwrap_or(0); (k, d) }).filter(|(_, d)| *d > 0).collect();
        (t1 - t0, delta)
    };
    let (loop_ops, loop_by) = run(&format!("loop({N})"));
    let (call_ops, call_by) = run(&format!("calls({N})"));
    let per_call = (call_ops - loop_ops) as f64 / N as f64;
    let mut extra: Vec<(String, f64)> = call_by
        .iter()
        .map(|(k, v)| (k.clone(), (*v as f64 - loop_by.get(k).copied().unwrap_or(0) as f64) / N as f64))
        .filter(|(_, d)| d.abs() >= 0.5)
        .collect();
    extra.sort_by(|a, b| b.1.total_cmp(&a.1));
    println!("opcodes per empty one-argument call {per_call:.2}: {extra:?}");
    assert!(per_call <= OPCODES_PER_CALL, "{per_call:.2} opcodes per empty one-argument call (bound {OPCODES_PER_CALL}): {extra:?}");
}

/// The bound on opcodes per empty one-argument call.
const OPCODES_PER_CALL: f64 = 8.0;
