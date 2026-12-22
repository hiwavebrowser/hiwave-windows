//! XPath 1.0 through the DOM's `document.evaluate`, `XPathEvaluator`, `XPathExpression` and `XPathResult`
//! (DOM Level 3 XPath). Rumble's htmx builds `new XPathEvaluator().createExpression('.//*[@*[ starts-with(name(), ...) ]]')`
//! at load and reads it with `iterateNext()`; the constructor was not defined, so htmx died before processing the page.
//! Pinned to Chrome for Testing 148.0.7778.216: `docs/diagnostics/2026-12-16/xpath-cft148.json` is every expression's
//! result type and value on `xpath-page.html` (probe `xpath-probe.mjs` beside them), replayed here in the same order on
//! the same page. Run by `cargo test -p rustkit-engine --lib --features headless xpath_engine`.

use super::*;
use crate::script_net_tests::serve_routes;

const RECEIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-16/xpath-cft148.json");
const PAGE: &str = include_str!("../../../../docs/diagnostics/2026-12-16/xpath-page.html");

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

#[test]
fn xpath_answers_as_chrome_does() {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "Chrome/148.0.7778.216");
    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    rt().block_on(engine.load_url(view, Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap())).expect("load");
    let mut wrong = Vec::new();
    for case in receipt["cases"].as_array().unwrap() {
        let (label, src, want) = (
            format!("{} {}", case["expr"].as_str().unwrap(), case["type"].as_str().unwrap()),
            case["src"].as_str().unwrap(),
            case["value"].as_str().unwrap(),
        );
        let got = match engine.execute_script(view, &format!("String({src})")) {
            Ok(v) => v.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&v).to_string(),
            Err(e) => format!("THREW {e}"),
        };
        // `execute_script` shows a string with its quotes escaped.
        let got = unescape(&got);
        if got != want {
            wrong.push(format!("{label}: want {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} case(s) differ:\n{}", wrong.len(), wrong.join("\n"));
}

/// Undo one level of Rust `Debug` escaping (`\"`, `\\`, `\n`) in a single pass.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}
