//! Symbols as weak keys: Chrome 148 accepts a non-registered symbol as a `WeakMap` key, `WeakSet` value,
//! `WeakRef` target and `FinalizationRegistry` target or unregister token (and in `getOrInsert*`); Boa threw
//! "expected target argument of type `object`" (57 test262 runs). Registered symbols (`Symbol.for`) still throw.
//!
//! Expected values: Chrome for Testing 148.0.7778.216
//! (`docs/diagnostics/2026-12-14/boa-weak-symbol-keys-probe.mjs`). Run by `cargo test -p rustkit-js --test
//! weak_symbol_keys`, the rustkit-js integration suite (the gate's crate-suites stage).

use rustkit_js::{JsRuntime, JsValue};
use std::collections::BTreeMap;

const CASES: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-weak-symbol-keys-cases.json");
const CHROME: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-weak-symbol-keys-cft148.json");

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
fn symbols_as_weak_keys_match_chrome() {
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
