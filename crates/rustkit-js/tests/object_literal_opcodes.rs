//! OBJECT-LITERAL CREATION (S0, jit_plan per-op table): what one two-property object literal costs,
//! counted in interpreter opcodes (`RUSTKIT_VM_STATS=1`), not timed. With the `obj-literal`
//! templates, `o = { a: i, b: i }` ran ten opcodes a loop turn: `StoreObjectLiteral`, a `Move` of
//! each value into a temporary and a `StoreLiteralSlot` for it, a `Move` of the new object into `o`,
//! and the loop's four. The count is the opcodes a loop of literals runs less the same loop with a
//! plain assignment, per literal. The flag is read once per process, so this is the only test in
//! its binary and sets it first. Runs in the rustkit-js crate suite (`cargo test -p rustkit-js`).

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
fn a_literal_of_locals_runs_one_opcode() {
    assert_eq!(std::env::var_os("RUSTKIT_VM_STATS"), None, "run this test without the flag in the environment");
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // The jit_plan's micro/alloc_object.js and micro/empty_loop.js as functions, a `var`
    // initialiser, and the shorthand form.
    rt.evaluate_script(
        "function assign(n) { var o; for (var i = 0; i < n; i++) { o = { a: i, b: i }; } return o.a; }
         function init(n) { var s = 0; for (var i = 0; i < n; i++) { var p = { x: i, y: s }; s = p.x; } return s; }
         function short(n) { var o; for (var a = 0; a < n; a++) { o = { a, n }; } return o.n; }
         function loop(n) { var o; for (var i = 0; i < n; i++) { o = i; } return o; }
         assign(10); init(10); short(10); loop(10);",
    )
    .unwrap();
    let mut run = |code: &str| -> (u64, BTreeMap<String, u64>) {
        let (t0, o0) = counts();
        match rt.evaluate_script(code).unwrap() {
            JsValue::Number(_) => {}
            other => panic!("{other:?}"),
        }
        let (t1, o1) = counts();
        let delta = o1
            .into_iter()
            .map(|(k, v)| {
                let d = v - o0.get(&k).copied().unwrap_or(0);
                (k, d)
            })
            .filter(|(_, d)| *d > 0)
            .collect();
        (t1 - t0, delta)
    };
    let (base, _) = run(&format!("loop({N})"));
    let mut report = String::new();
    let mut worst = 0.0f64;
    // Each case's own opcodes beyond the literal and the plain loop: `init` also reads `p.x` (one
    // `GetPropertyByName` a turn).
    for (name, code, own) in [("assign", format!("assign({N})"), 0.0), ("init", format!("init({N})"), 1.0), ("short", format!("short({N})"), 0.0)] {
        let (total, ops) = run(&code);
        let per = (total as f64 - base as f64) / N as f64 - own;
        let moves = ops.get("Move").copied().unwrap_or(0) as f64 / N as f64;
        report.push_str(&format!("{name}: {per:.2} opcodes a literal above the plain loop, {moves:.2} Moves a turn; {ops:?}\n"));
        worst = worst.max(per);
        assert!(moves < 0.01, "{name}: a literal of locals copies them first\n{report}");
    }
    // The one-opcode path is capped at 16 properties (OBJECT_LITERAL_TEMPLATE_MAX): one more and
    // the literal takes the per-property defines, so a big data literal keeps no value live in a
    // register beyond its own define.
    let literal = |n: usize| {
        let props: Vec<String> = (0..n).map(|i| format!("p{i}: v")).collect();
        format!("(function (v) {{ var o = {{ {} }}; return o.p0; }})(1)", props.join(", "))
    };
    let (_, at_cap) = run(&literal(16));
    let (_, past_cap) = run(&literal(17));
    report.push_str(&format!("16 properties: {at_cap:?}\n17 properties: {past_cap:?}\n"));
    assert_eq!(at_cap.get("StoreObjectLiteral"), Some(&1), "{report}");
    assert_eq!(at_cap.get("DefineOwnPropertyByName"), None, "{report}");
    assert_eq!(past_cap.get("StoreObjectLiteral"), None, "{report}");
    assert_eq!(past_cap.get("DefineOwnPropertyByName"), Some(&17), "{report}");
    println!("{report}");
    // Before: 5.0 (StoreObjectLiteral, 2 Move + 2 StoreLiteralSlot and the Move into `o`, less the
    // plain loop's one Move). After: 0, the literal is one opcode in place of the plain loop's Move.
    assert!(worst <= 0.01, "the literal runs more than one opcode\n{report}");
}
