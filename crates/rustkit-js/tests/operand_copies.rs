//! S0 item 4 (jit_plan, docs/diagnostics/2026-11-15): `var`-heavy numeric loops spent a third of
//! their opcodes in `Move` (navier-stokes: 32%). Most were operand copies the compiler made to be
//! safe: a local read before a later operand was copied whenever that operand held ANY assignment
//! or update (`lastX + x[++currentRow]` copied `lastX` for an update of `currentRow`), and `++i`
//! as an operand ran `Inc` into a temporary and a `Move` back. This counts, from the interpreter's
//! own counters (`RUSTKIT_VM_STATS=1`, not a timing), the opcodes and `Move`s a turn of
//! navier-stokes's `lin_solve` inner loop runs. The flag is read once per process, so this is the
//! only test in its binary and sets it first. Runs in the rustkit-js crate suite
//! (`cargo test -p rustkit-js`).

use rustkit_js::{vm_stats_report, JsRuntime, JsValue};

/// (total opcodes, `Move`s) executed on this thread so far, from the counters' report.
fn counts() -> (u64, u64) {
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
    let moves = report
        .lines()
        .find_map(|l| {
            let mut w = l.split_whitespace();
            (w.next() == Some("Move")).then(|| w.next().and_then(|n| n.parse().ok()))
        })
        .flatten()
        .unwrap_or(0);
    (total, moves)
}

const N: u64 = 10_000;

#[test]
fn a_lin_solve_turn_copies_no_operand() {
    assert_eq!(std::env::var_os("RUSTKIT_VM_STATS"), None, "run this test without the flag in the environment");
    // SAFETY: the only test in this binary; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("RUSTKIT_VM_STATS", "1") };
    let mut rt = JsRuntime::new().unwrap();
    // navier-stokes.js `lin_solve`'s inner loop (JetStream 2.2), as a function of its locals.
    rt.evaluate_script(
        "function lin(x, x0, a, invC, n) {
           var lastRow = 0, currentRow = 1, nextRow = 2, lastX = x[1];
           for (var i = 1; i <= n; i++)
             lastX = x[currentRow] = (x0[currentRow] + a*(lastX+x[++currentRow]+x[++lastRow]+x[++nextRow])) * invC;
           return lastX;
         }
         function loop(n) { var s = 0; for (var i = 1; i <= n; i++) { s = i; } return s; }
         var X = new Float64Array(20010), X0 = new Float64Array(20010);
         for (var q = 0; q < X0.length; q++) X0[q] = q % 7;
         lin(X, X0, 0.5, 0.25, 10); loop(10);",
    )
    .unwrap();
    let mut run = |code: &str| -> (u64, u64) {
        let (t0, m0) = counts();
        match rt.evaluate_script(code).unwrap() {
            JsValue::Number(_) => {}
            other => panic!("{other:?}"),
        }
        let (t1, m1) = counts();
        (t1 - t0, m1 - m0)
    };
    // Per turn: a run of 2N turns less a run of N, so a call's own opcodes (its prologue and
    // return, which differ between the two functions) cancel out.
    let mut per_turn = |call: &str| {
        let (t1, m1) = run(&format!("{call}{N})"));
        let (t2, m2) = run(&format!("{call}{})", 2 * N));
        ((t2 - t1) as f64 / N as f64, (m2 - m1) as f64 / N as f64)
    };
    let (base, base_moves) = per_turn("loop(");
    let (total, moves) = per_turn("lin(X, X0, 0.5, 0.25, ");
    let per = total - base;
    let moves = moves - base_moves;
    println!("lin_solve turn: {per:.2} opcodes above the plain loop, {moves:.2} Moves");
    // develop a65007144: 24.00 opcodes and 10.00 Moves a turn. The bounds are the values after the
    // change; the two Moves left are the chained assignment `lastX = x[currentRow] = ...`.
    assert!(moves <= MOVES_BOUND, "{moves:.2} Moves a turn, expected at most {MOVES_BOUND}");
    assert!(per <= OPCODES_BOUND, "{per:.2} opcodes a turn, expected at most {OPCODES_BOUND}");
}

const MOVES_BOUND: f64 = 2.0;
const OPCODES_BOUND: f64 = 16.0;
