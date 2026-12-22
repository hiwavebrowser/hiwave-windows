//! `ElementInternals` and `HTMLElement.attachInternals()` (HTML §4.13.7): what a custom element exposes to forms,
//! assistive technology and `:state()`. Rumble's `rum-button` calls `attachInternals()` in its constructor and reads
//! `internals.form`, so every one of its buttons threw. Pinned to Chrome for Testing 148.0.7778.216
//! (`docs/diagnostics/2026-12-16/element-internals-cft148.json`, probe beside it), run in a loaded page: selector lists
//! (`customElements` finds its candidates with one) are answered by the engine, not by the bindings-only harness.
//! Not covered: `:state()` selectors, a labelled element's `labels` (a plain array here), a disabled `<fieldset>`
//! ancestor, `formResetCallback`. Run by `cargo test -p rustkit-engine --lib --features headless element_internals`.

use super::*;
use crate::script_net_tests::serve_routes;

const RECEIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-16/element-internals-cft148.json");
const PAGE: &str = "<!doctype html><html><body><form id=f></form><div id=host></div></body></html>";

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

#[test]
fn element_internals_answer_as_chrome_does() {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "Chrome/148.0.7778.216");
    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    rt().block_on(engine.load_url(view, Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap())).expect("load");
    let mut wrong = Vec::new();
    for case in receipt["cases"].as_array().unwrap() {
        let (name, src, want) = (case["name"].as_str().unwrap(), case["src"].as_str().unwrap(), case["value"].as_str().unwrap());
        let got = match engine.execute_script(view, &format!("String({src})")) {
            Ok(v) => v.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&v).to_string(),
            Err(e) => format!("THREW {e}"),
        };
        if got != want {
            wrong.push(format!("{name}: want {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} case(s) differ:\n{}", wrong.len(), wrong.join("\n"));
}
