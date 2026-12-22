//! #1572 retention checks (Atlas): marking the engine's own module promises handled hides no page
//! error. A page with (a) a classic script's `import("./missing.js")` and no catch, (b) a module
//! script that throws at top level, and (c) a module whose top-level `await` rejects gets exactly
//! Chrome's events: one `unhandledrejection` (a TypeError, for the promise `import()` handed to
//! the page), and one window `error` each for (b) and (c); and the console counts that one
//! unhandled rejection and three uncaught errors (the two scripts and that rejection), nothing more.
//!
//! Expected values: Chrome for Testing 148.0.7778.216, headless
//! (`docs/diagnostics/2026-12-01/module_rejections/`: `page.html`, recorded by `record.mjs` into
//! `cft148.json`: the page's event log, and Chrome's uncaught page errors, three). Runs in
//! `cargo test -p rustkit-engine --lib --features headless` (CI and the batch).

use super::inspector::InspectorSummary;
use super::inspector_engine_tests::{inspected_engine, records};
use super::*;
use crate::script_net_tests::serve_routes;

const PAGE: &str = include_str!("../../../../docs/diagnostics/2026-12-01/module_rejections/page.html");
const CHROME: &str = include_str!("../../../../docs/diagnostics/2026-12-01/module_rejections/cft148.json");

fn read(engine: &mut Engine, view: EngineViewId, expr: &str) -> String {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string()
}

#[test]
fn an_uncaught_import_and_failing_module_scripts_report_as_in_chrome() {
    let chrome: serde_json::Value = serde_json::from_str(CHROME).expect("cft148.json");
    let want: Vec<String> =
        chrome["sortedLog"].as_array().expect("sortedLog").iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert_eq!(chrome["pageErrors"].as_array().map(Vec::len), Some(3), "Chrome's uncaught page errors");

    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let (mut engine, view) = inspected_engine(EngineConfig::default());
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    for _ in 0..400 {
        if read(&mut engine, view, "window.__log.length >= 3") == "true" {
            break;
        }
        rt.block_on(engine.pump_live(view, 16));
    }
    // A few more turns: a duplicate event would arrive in them.
    for _ in 0..10 {
        rt.block_on(engine.pump_live(view, 16));
    }
    let got = read(&mut engine, view, "window.__log.slice().sort().join('|')");
    assert_eq!(got, want.join("|"), "the page's events (Chrome: {want:?})");

    let summary = InspectorSummary::from_records(&records(&engine, view), &[]);
    assert_eq!(summary.unhandled_rejections, 1, "only the page's import() promise: {summary:?}");
    // `script_errors` counts uncaught exceptions with unhandled rejections included: the two module
    // scripts and the import(), Chrome's three uncaught page errors.
    assert_eq!(summary.script_errors, 3, "{summary:?}");
}
