//! PARSEINT-PRECISION: `parseInt` of a long decimal or power-of-two-radix string is the correctly
//! rounded value, as the spec requires for radixes 2, 4, 8, 10, 16 and 32 (step 14) and as Chrome
//! gives. Boa accumulated `result * radix + digit` in f64 past 16 digits, rounding at every step:
//! `parseInt("18446462598732840000")` was 18446462598732839000, and JetStream's OfflineAssembler,
//! which parses its constants back with `Number.parseInt`, failed its own output check in the page.
//! Expected values: Chrome for Testing 148.0.7778.216 (`tools/parity_oracle/parseint_cases.json`,
//! `js_cases_log.mjs --write`). Run by `cargo test -p rustkit-js` (gate stage 1).

use rustkit_js::{JsRuntime, JsValue};

#[test]
fn parse_int_matches_chrome_for_long_digit_strings() {
    let mut rt = JsRuntime::new().unwrap();
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../../../tools/parity_oracle/parseint_cases.json")).expect("cases");
    let mut wrong = Vec::new();
    for c in data["cases"].as_array().expect("cases") {
        let chrome = c["chrome"].as_str().expect("run js_cases_log.mjs --write");
        let got = match rt.evaluate_script(c["js"].as_str().unwrap()) {
            Ok(JsValue::String(s)) => s,
            other => format!("{other:?}"),
        };
        if got != chrome {
            wrong.push(format!("{}:\n  rustkit {got}\n  chrome  {chrome}", c["name"]));
        }
    }
    assert!(wrong.is_empty(), "{} differ\n{}", wrong.len(), wrong.join("\n"));
}
