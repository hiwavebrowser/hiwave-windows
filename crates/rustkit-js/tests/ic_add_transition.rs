//! IC-ADD-TRANSITION: a property ADD (`this.x = v` in a constructor, `o.x = v` on an object that has
//! no `x`) must keep doing what the spec says once it is cached: a setter, a read-only property or a
//! Proxy that appears anywhere up the chain after the site warmed must be honoured, and a
//! non-extensible or frozen receiver refuses the add. Each case warms the site on 50 objects first.
//! Atlas's dictionary-mode case is the first: a prototype with 1100 properties is unique-shaped, and
//! Boa adds a property to a unique shape IN PLACE (same shape address), so a guard that compared
//! addresses alone would miss the new setter.
//!
//! Expected values: Chrome for Testing 148.0.7778.216 (`tools/parity_oracle/ic_add_transition_cases.json`,
//! `js_cases_log.mjs --write`). Runs in `cargo test -p rustkit-js` (CI and the batch).

use rustkit_js::{JsRuntime, JsValue};

#[test]
fn a_warmed_add_site_honours_what_later_appears_on_the_chain_as_in_chrome() {
    let data: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tools/parity_oracle/ic_add_transition_cases.json"
    ))
    .expect("cases");
    let cases = data["cases"].as_array().expect("cases");
    let mut wrong = Vec::new();
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let chrome = c["chrome"].as_str().expect("run js_cases_log.mjs --write");
        let mut rt = JsRuntime::new().unwrap();
        let got = match rt.evaluate_script(c["js"].as_str().unwrap()) {
            Ok(JsValue::String(s)) => s,
            other => format!("{other:?}"),
        };
        if got != chrome {
            wrong.push(format!("{name}:\n  rustkit {got}\n  chrome  {chrome}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} differ\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}
