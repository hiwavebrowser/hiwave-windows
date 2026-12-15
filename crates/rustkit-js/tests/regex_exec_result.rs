//! REGEX-EXEC: `RegExp.prototype.exec` builds its result array from a cached shape, in one step.
//!
//! `RegExpBuiltinExec` made the match array with `ArrayCreate` and then defined `index`, `input`,
//! `0`, `groups` and every capture one at a time through `[[DefineOwnProperty]]`, and it built the
//! `indices` list (and the match's index pair) on every call, `d` flag or not. A sample of 1M
//! `exec` calls on the Mac put ~80% of the time in that construction and ~10% in the matcher
//! (`docs/diagnostics/2026-11-30/regex_exec_profile.md`).
//!
//! `rustkit_js::regexp_exec_result_counts()` counts, in this process, the objects exec allocated for
//! its results and the properties it defined one at a time; the count is process-wide, so this file
//! holds one test (nothing else runs an exec while it counts). The semantics are pinned against
//! Chrome for Testing 148.0.7778.216 (`tools/parity_oracle/regex_exec_result_cases.json`,
//! `js_cases_log.mjs --write`): the result's keys in order, descriptors, prototype, undefined
//! captures, named groups, `d` indices, `lastIndex` with `g`/`y`, independence of results, no
//! setters on `Array.prototype` called, and the `String.prototype` paths that go through exec.
//! Run by `cargo test -p rustkit-js` (gate stage 1, every crate's suite).

use rustkit_js::{JsRuntime, JsValue, regexp_exec_result_counts};

fn run(rt: &mut JsRuntime, js: &str) -> String {
    match rt.evaluate_script(js) {
        Ok(JsValue::String(s)) => s,
        other => format!("{other:?}"),
    }
}

/// Runs `js` and returns what exec counted while it ran: (allocations, one-at-a-time defines).
fn counted(rt: &mut JsRuntime, js: &str, want: &str) -> (u64, u64) {
    let (a0, d0) = regexp_exec_result_counts();
    let got = run(rt, js);
    let (a1, d1) = regexp_exec_result_counts();
    assert_eq!(got, want, "{js}");
    (a1 - a0, d1 - d0)
}

#[test]
fn an_exec_result_is_one_allocation_with_no_property_definitions_and_matches_chrome() {
    let mut rt = JsRuntime::new().unwrap();
    let mut wrong = Vec::new();
    // 1000 successful execs of a two-capture regex, no `d` flag, no named groups.
    let (allocs, defines) = counted(
        &mut rt,
        "(function(){var r=/([a-z]+)-(\\d+)/,n=0;for(var i=0;i<1000;i++)n+=r.exec('xx foo-123 yy').index;return String(n)})()",
        "3000",
    );
    if allocs > 1000 || defines > 0 {
        wrong.push(format!("plain: {allocs} allocations and {defines} one-at-a-time defines for 1000 execs (want <= 1000 and 0)"));
    }
    // With `d` and a named group the indices list and its pairs are real allocations, but nothing
    // is defined one property at a time.
    let (allocs, defines) = counted(
        &mut rt,
        "(function(){var r=/(?<a>b)(c)?(d)/d,n=0;for(var i=0;i<1000;i++)n+=r.exec('xbd').indices.length;return String(n)})()",
        "4000",
    );
    if defines > 0 {
        wrong.push(format!("d flag: {defines} one-at-a-time defines for 1000 execs (want 0; {allocs} allocations)"));
    }

    // The semantics, against Chrome.
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../../../tools/parity_oracle/regex_exec_result_cases.json")).expect("cases");
    for c in data["cases"].as_array().expect("cases") {
        let chrome = c["chrome"].as_str().expect("run js_cases_log.mjs --write");
        let got = run(&mut rt, c["js"].as_str().unwrap());
        if got != chrome {
            wrong.push(format!("{}:\n  rustkit {got}\n  chrome  {chrome}", c["name"]));
        }
    }
    assert!(wrong.is_empty(), "{} differ\n{}", wrong.len(), wrong.join("\n"));
}
