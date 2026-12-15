//! REGEX1: a regex that can only match at one position tries that position only.
//!
//! - Anchored at the start (`^` first in every alternative, no `m` flag): regress skipped its
//!   start-anchored shortcut when built with the `utf16` feature (Boa's build), so a failing
//!   `/^x/` searched every position of the string. JetStream's OfflineAssembler lexes by matching
//!   `^`-patterns against the rest of a large source string (~400k matches per iteration).
//! - Sticky (`y`): Boa emulated it by searching the rest of the string and rejecting a match that
//!   did not start at `lastIndex`, so a failing sticky match was linear in the remaining length
//!   (and `split`, whose splitter is sticky, quadratic).
//!
//! The speed pins time 200 failing matches against a 1M-character string; before the patch they
//! took ~0.6 s in a release build and several seconds in a debug one, after it well under a
//! millisecond, so the 250 ms bound has wide margin both ways (rule 7). The semantics are pinned
//! against Chrome for Testing 148.0.7778.216 (`tools/parity_oracle/regex_anchor_sticky_cases.json`,
//! `js_cases_log.mjs --write`). Run by `cargo test -p rustkit-js` (gate stage 1, every crate's
//! suite).

use rustkit_js::{JsRuntime, JsValue};
use std::time::{Duration, Instant};

const BOUND: Duration = Duration::from_millis(250);

fn run(rt: &mut JsRuntime, js: &str) -> String {
    match rt.evaluate_script(js) {
        Ok(JsValue::String(s)) => s,
        other => format!("{other:?}"),
    }
}

/// Builds `globalThis.S` with `make`, makes one warm-up match (the UCS-2 copy of a one-byte string
/// is made once and kept), then times `body` (200 failing matches returning a count as a string).
fn time_failing(rt: &mut JsRuntime, make: &str, body: &str) -> (String, Duration) {
    run(rt, &format!("globalThis.S = {make}; ({body}); ''"));
    let t = Instant::now();
    let got = run(rt, body);
    (got, t.elapsed())
}

#[test]
fn a_failing_anchored_match_does_not_search_the_string() {
    let mut rt = JsRuntime::new().unwrap();
    let mut wrong = Vec::new();
    for (what, make) in [("one-byte", "'a'.repeat(1e6)"), ("two-byte", "'\\u4e2d'.repeat(1e6)")] {
        // The OfflineAssembler lexer's shape: String.prototype.match with a `^` literal.
        let body = "(function(){var n=0;for(var i=0;i<200;i++){if(S.match(/^#([^\\n]*)/))n++;if(/^\\/\\/ ?([^\\n]*)/.test(S))n++}return String(n)})()";
        let (got, took) = time_failing(&mut rt, make, body);
        if got != "0" || took > BOUND {
            wrong.push(format!("{what} ^-match: result {got}, {took:?} for 400 failing matches (bound {BOUND:?})"));
        }
        // A global `^` regex from a lastIndex past 0 cannot match either.
        let body = "(function(){var r=/^a/g,n=0;for(var i=0;i<200;i++){r.lastIndex=1;if(r.test(S))n++}return String(n)})()";
        let (got, took) = time_failing(&mut rt, make, body);
        if got != "0" || took > BOUND {
            wrong.push(format!("{what} ^/g from lastIndex 1: result {got}, {took:?} (bound {BOUND:?})"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_failing_sticky_match_tries_one_position() {
    let mut rt = JsRuntime::new().unwrap();
    let mut wrong = Vec::new();
    for (what, make) in [("one-byte", "'a'.repeat(1e6) + '#'"), ("two-byte", "'\\u4e2d'.repeat(1e6) + '#'")] {
        // `#` exists, at the very end: a search finds it and then rejects it, every time.
        let body = "(function(){var r=/#/y,n=0;for(var i=0;i<200;i++){r.lastIndex=i;if(r.test(S))n++}return String(n)})()";
        let (got, took) = time_failing(&mut rt, make, body);
        if got != "0" || took > BOUND {
            wrong.push(format!("{what} sticky: result {got}, {took:?} for 200 failing matches (bound {BOUND:?})"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn split_on_a_long_string_is_not_quadratic() {
    let mut rt = JsRuntime::new().unwrap();
    // 20k characters between separators: every position the splitter tries fails, and each failure
    // searched on to the next comma (20k * 20k / 2 steps per piece before the patch).
    run(&mut rt, "globalThis.S = ('x'.repeat(20000) + ',').repeat(5); ''");
    let t = Instant::now();
    let got = run(&mut rt, "S.split(/,/).map(function(p){return p.length}).join()");
    let took = t.elapsed();
    assert_eq!(got, "20000,20000,20000,20000,20000,0");
    assert!(took < BOUND * 4, "split of 100k characters took {took:?} (bound {:?})", BOUND * 4);
}

#[test]
fn anchored_and_sticky_semantics_match_chrome() {
    let mut rt = JsRuntime::new().unwrap();
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../../../tools/parity_oracle/regex_anchor_sticky_cases.json")).expect("cases");
    let mut wrong = Vec::new();
    for c in data["cases"].as_array().expect("cases") {
        let chrome = c["chrome"].as_str().expect("run js_cases_log.mjs --write");
        let got = run(&mut rt, c["js"].as_str().unwrap());
        if got != chrome {
            wrong.push(format!("{}:\n  rustkit {got}\n  chrome  {chrome}", c["name"]));
        }
    }
    assert!(wrong.is_empty(), "{} differ\n{}", wrong.len(), wrong.join("\n"));
}
