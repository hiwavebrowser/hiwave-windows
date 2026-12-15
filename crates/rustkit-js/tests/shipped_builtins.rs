//! `Array.fromAsync`, `Error.isError` and `Atomics.pause`: Chrome 148 ships all three, and Boa had them
//! behind its `experimental` feature, so a page saw `undefined` (test262: 186 `Array.fromAsync` runs failed
//! with "not a callable function").
//!
//! Expected values: Chrome for Testing 148.0.7778.216
//! (`docs/diagnostics/2026-12-14/boa-shipped-builtins-probe.mjs`). Run by `cargo test -p rustkit-js --test
//! shipped_builtins`, the rustkit-js integration suite (the gate's crate-suites stage).

use rustkit_js::{JsRuntime, JsValue};
use std::collections::BTreeMap;

const CASES: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-shipped-builtins-cases.json");
const CHROME: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-shipped-builtins-cft148.json");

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
fn from_async_is_error_and_atomics_pause_match_chrome() {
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
