//! `continue` to a label of a stacked label set (`a: b: for (...) { ... continue a; }`) must continue the
//! loop the set labels, whichever label of the set names it. test262 added labeled-continue-label-set.js
//! and labeled-continue-label-set-nested.js on 2026-12-08; with them the runner spun at 98% CPU for hours.
//!
//! Each program runs on a thread with a wall-clock limit, so a hang fails this test and does not stall the
//! suite. Expected values come from the spec (a labelled `continue` is the plain `continue` of the labelled
//! loop); Chrome 148 agrees on every program (checked in docs/diagnostics/2026-12-16/label-set-continue-cft148.json).
//!
//! Run by `cargo test -p rustkit-js --test label_set_continue`, the rustkit-js integration suite (the
//! gate's crate-suites stage).

use rustkit_js::{JsRuntime, JsValue};
use std::sync::mpsc;
use std::time::Duration;

fn run(src: &'static str) -> Result<String, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let mut rt = JsRuntime::new().unwrap();
            rt.set_loop_iteration_limit(1_000_000);
            let r = rt.evaluate_script(src);
            let _ = tx.send(match r {
                Ok(JsValue::String(s)) => Ok(s.to_string()),
                Ok(JsValue::Number(n)) => Ok(n.to_string()),
                Ok(other) => Ok(format!("{other:?}")),
                Err(e) => Err(e.to_string()),
            });
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| Err("HANG: no result in 5 s".to_string()))
}

#[test]
fn continue_by_the_outer_label_of_a_set_continues_the_loop() {
    assert_eq!(
        run("var n = 0; a: b: for (var i = 0; i < 3; i++) { n++; continue a; n += 100; } n"),
        Ok("3".to_string())
    );
}

#[test]
fn continue_by_the_inner_label_of_a_set_continues_the_loop() {
    assert_eq!(
        run("var n = 0; a: b: for (var i = 0; i < 3; i++) { n++; continue b; n += 100; } n"),
        Ok("3".to_string())
    );
}

#[test]
fn continue_from_a_nested_loop_by_a_label_of_the_set() {
    assert_eq!(
        run("var n = 0; a: b: for (var i = 0; i < 3; i++) { \
             for (var j = 0; j < 3; j++) { n++; continue a; } n += 100; } n"),
        Ok("3".to_string())
    );
    assert_eq!(
        run("var n = 0; a: b: for (var i = 0; i < 3; i++) { \
             for (var j = 0; j < 3; j++) { n++; continue b; } n += 100; } n"),
        Ok("3".to_string())
    );
}

#[test]
fn continue_by_a_label_of_a_set_on_the_other_loop_kinds() {
    assert_eq!(
        run("var n = 0, i = 0; a: b: while (i < 3) { i++; n++; continue a; n += 100; } n"),
        Ok("3".to_string())
    );
    assert_eq!(
        run("var n = 0, i = 0; a: b: do { i++; n++; continue b; n += 100; } while (i < 3); n"),
        Ok("3".to_string())
    );
    assert_eq!(
        run("var n = 0; a: b: for (var k of [1, 2, 3]) { n++; continue a; n += 100; } n"),
        Ok("3".to_string())
    );
    assert_eq!(
        run("var n = 0; a: b: for (var k in {x: 1, y: 2, z: 3}) { n++; continue b; n += 100; } n"),
        Ok("3".to_string())
    );
}

#[test]
fn a_three_label_set_and_a_labelled_continue_inside_try() {
    assert_eq!(
        run("var n = 0; a: b: c: for (var i = 0; i < 3; i++) { n++; continue a; n += 100; } n"),
        Ok("3".to_string())
    );
    assert_eq!(
        run("var n = 0; a: b: for (var i = 0; i < 3; i++) { try { n++; continue a; } finally { n += 10; } } n"),
        Ok("33".to_string())
    );
}

#[test]
fn break_by_either_label_of_a_set_leaves_the_loop() {
    assert_eq!(run("var n = 0; a: b: for (;;) { n++; break a; } n"), Ok("1".to_string()));
    assert_eq!(run("var n = 0; a: b: for (;;) { n++; break b; } n"), Ok("1".to_string()));
    assert_eq!(
        run("var n = 0; a: b: for (;;) { for (;;) { n++; break a; } n += 100; } n"),
        Ok("1".to_string())
    );
}

/// A `continue` whose label does not name an iteration statement is an early SyntaxError, before any code runs
/// (Chrome 148.0.7778.216: docs/diagnostics/2026-12-16/label-set-continue-throws-cft148.json). The fix for
/// label sets must not make these reach a loop: `loop_has_label` looks only at labels directly below a loop.
/// The pin also holds `withLabel` (`a: with (o) for (;;) { continue a; }`); the engine still accepts it (no `with`
/// visitor in `check_labels`), so it is deliberately not listed here: follow-up row.
#[test]
fn continue_by_a_label_that_does_not_name_a_loop_is_a_syntax_error() {
    for src in [
        "a: { for (;;) { continue a; } }",
        "a: { b: for (;;) { continue a; } }",
        "a: if (1) for (;;) { continue a; }",
        "for (;;) { continue zz; }",
        "a: b: { continue b; }",
    ] {
        let err = run(src).expect_err(src);
        assert!(err.contains("SyntaxError"), "{src}: {err}");
        assert!(!err.contains("HANG") && !err.contains("RuntimeLimit"), "{src}: it ran: {err}");
    }
}
