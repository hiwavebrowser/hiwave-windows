//! `DisposableStack`, `AsyncDisposableStack` and `SuppressedError` (explicit resource management): Chrome 148 ships
//! them; Boa had none (438 test262 runs, all of `built-ins/DisposableStack`, `AsyncDisposableStack` and
//! `SuppressedError`). The cases cover LIFO disposal, the SuppressedError chain, `use`/`adopt`/`defer`/`move`, the
//! errors on a disposed stack, the async fallback to `Symbol.dispose`, and the microtask order of `disposeAsync`.
//!
//! Expected values: Chrome for Testing 148.0.7778.216
//! (`docs/diagnostics/2026-12-14/boa-disposable-stack-probe.mjs`). Run by `cargo test -p rustkit-js --test
//! disposable_stack`, the rustkit-js integration suite (the gate's crate-suites stage).

use rustkit_js::{JsRuntime, JsValue};
use std::collections::BTreeMap;

const CASES: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-disposable-stack-cases.json");
const CHROME: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-disposable-stack-cft148.json");

fn eval(rt: &mut JsRuntime, body: &str) -> String {
    let src = format!(
        "(function () {{ try {{ return String((function () {{ {body} }})()); }} catch (e) {{ return 'THROWN:' + e.name; }} }})()"
    );
    match rt.evaluate_script(&src) {
        Ok(JsValue::String(s)) => s,
        other => format!("?{other:?}"),
    }
}

/// The case's setup runs in one script and its result is read in a later one, so a promise callback has run
/// in between (as the page's microtask checkpoint does).
fn run(case: &serde_json::Value) -> String {
    let mut rt = JsRuntime::new().unwrap();
    eval(&mut rt, case["setup"].as_str().unwrap());
    eval(&mut rt, case["read"].as_str().unwrap())
}

#[test]
fn disposable_stack_and_suppressed_error_match_chrome() {
    let cases: BTreeMap<String, serde_json::Value> = serde_json::from_str(CASES).unwrap();
    let want: BTreeMap<String, String> = serde_json::from_str(CHROME).unwrap();
    let wrong: Vec<String> = want
        .iter()
        .filter_map(|(k, v)| {
            let got = run(&cases[k]);
            (&got != v).then(|| format!("{k}: chrome {v:?}, here {got:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), want.len(), wrong.join("\n"));
}
