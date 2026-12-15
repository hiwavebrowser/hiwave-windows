//! WORK-COUNT (CAPTURE-SCRIPT-BUDGET, #1495): a capture's script budget is charged in units of work,
//! one a function call and one a loop back-edge, the two places the interpreter checks its interrupt.
//! Moving or fusing opcodes (CALL-PATH), moving the counter, or a JIT must not change where units
//! are counted, or every page's budget moves. This pins the points by counting, not timing. Runs in
//! the rustkit-js crate suite (`cargo test -p rustkit-js`).

use rustkit_js::{work_units, JsRuntime, JsValue};

const N: u64 = 10_000;

fn units(rt: &mut JsRuntime, code: &str) -> u64 {
    let before = work_units();
    match rt.evaluate_script(code).unwrap() {
        JsValue::Number(_) => {}
        other => panic!("{other:?}"),
    }
    work_units().wrapping_sub(before)
}

#[test]
fn a_unit_is_one_call_or_one_loop_back_edge() {
    let mut rt = JsRuntime::new().unwrap();
    rt.evaluate_script(
        "function f(a) { return a; }
         function calls(n) { var s = 0; for (var i = 0; i < n; i++) { s = f(i); } return s; }
         function loop(n) { var s = 0; for (var i = 0; i < n; i++) { s = i; } return s; }
         function method(n) { var o = { g: function (a) { return a; } }, s = 0;
           for (var i = 0; i < n; i++) { s = o.g(i); } return s; }
         function native(n) { var s = 0; for (var i = 0; i < n; i++) { s = Math.abs(i); } return s; }
         calls(1); loop(1); method(1); native(1);",
    )
    .unwrap();
    let one = units(&mut rt, &format!("loop({N})"));
    let two = units(&mut rt, &format!("loop({})", 2 * N));
    assert_eq!(two - one, N, "a loop of {N} more turns counted {} more units, not one a back-edge", two - one);
    for (name, what) in [("calls", "an ordinary call"), ("method", "a method call"), ("native", "a native call")] {
        let with = units(&mut rt, &format!("{name}({N})"));
        assert_eq!(with - one, N, "{N} turns with {what} counted {} units more than the same loop without it", with - one);
    }
}
