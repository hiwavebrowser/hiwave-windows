//! Escaped class-element modifiers: `st\u0061tic`, `a\u0073ync`, and escaped `get`/`set` are field or method
//! names, not the modifier, so ASI separates them from the next element. Boa threw "keyword must not contain
//! escaped characters". Chrome for Testing 148 rejected escaped `get`/`set` before another element name;
//! Chrome 159 and the spec accept that ASI (`escaped-get-set-fields`).
//!
//! Expected values: Chrome for Testing 148.0.7778.216, except `get_field_asi_before_method`, which follows
//! Chrome 159 and the spec (`docs/diagnostics/2026-12-14/boa-escaped-class-modifiers-probe.mjs`). Run by
//! `cargo test -p rustkit-js --test escaped_class_modifiers`, the rustkit-js integration suite (the gate's
//! crate-suites stage).

use rustkit_js::{JsRuntime, JsValue};
use std::collections::BTreeMap;

const CASES: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-escaped-class-modifiers-cases.json");
const CHROME: &str = include_str!("../../../docs/diagnostics/2026-12-14/boa-escaped-class-modifiers-cft148.json");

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
fn escaped_class_modifiers_match_chrome() {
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
