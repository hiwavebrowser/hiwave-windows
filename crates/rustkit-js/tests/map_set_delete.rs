//! BOA-MAP-DELETE: `Map.prototype.delete` and `Set.prototype.delete` are O(1) (amortised), as in
//! every browser. Boa's `OrderedMap::remove` / `OrderedSet::delete` did `IndexMap::shift_remove`,
//! which shifts every later entry: N deletes cost O(N^2) (Athena, #1561: 30k sets + 30k deletes was
//! 930 ms against 10 ms for the sets alone). That hits every page with a delete-heavy Map or Set (LRU
//! caches, listener registries). Here 60k inserts then 60k deletes, front to back (the worst order
//! for a shift), for a Map and for a Set: the delete phase must cost less than 25x the insert phase
//! (O(N^2) makes it hundreds of times; O(1) about 1-2x, so the bound has room for a loaded runner,
//! rule 7). Runs in rustkit-js's integration tests (CI and the batch).

use rustkit_js::{JsRuntime, JsValue};
use std::time::Instant;

fn ratio(rt: &mut JsRuntime, fill: &str, drain: &str) -> f64 {
    let t = Instant::now();
    rt.evaluate_script(fill).unwrap();
    let fill_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let left = rt.evaluate_script(drain).unwrap();
    let drain_s = t.elapsed().as_secs_f64();
    assert!(matches!(left, JsValue::Number(n) if n == 0.0), "{left:?}");
    drain_s / fill_s.max(1e-6)
}

#[test]
fn deleting_every_entry_of_a_map_or_set_is_not_quadratic() {
    let mut rt = JsRuntime::new().unwrap();
    let map = ratio(
        &mut rt,
        "var m = new Map(); for (var i = 0; i < 60000; i++) m.set(i, i); 0",
        "for (var i = 0; i < 60000; i++) m.delete(i); m.size",
    );
    let set = ratio(
        &mut rt,
        "var s = new Set(); for (var i = 0; i < 60000; i++) s.add(i); 0",
        "for (var i = 0; i < 60000; i++) s.delete(i); s.size",
    );
    eprintln!("delete phase / insert phase: Map {map:.2}x, Set {set:.2}x");
    assert!(
        map < 25.0 && set < 25.0,
        "delete phase / insert phase: Map {map:.1}x, Set {set:.1}x (want < 25x)"
    );
}

/// Order after deletes, re-adds and deletes during iteration is unchanged by the fix: Chrome for
/// Testing 148.0.7778.216's answers (`tools/parity_oracle/map_set_delete_cases.json`,
/// `js_cases_log.mjs --write`).
#[test]
fn deletes_keep_insertion_order_as_in_chrome() {
    let data: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tools/parity_oracle/map_set_delete_cases.json"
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
