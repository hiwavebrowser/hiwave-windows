//! `new FormData(form)` on an ordinary form (HTML "constructing the entry list"): the controls in tree order, those a
//! `form` attribute names included, a control in a disabled fieldset or a disabled option left out, every selected option
//! of a `multiple` select, a `dirname` entry, `_charset_`, and an empty file for a file input with none chosen. Pinned to
//! Chrome for Testing 148.0.7778.216: `docs/diagnostics/2026-12-16/form-data-form-cft148.json` (probe
//! `form-data-form-probe.mjs` beside it) holds each form's markup and entry list, replayed here on the same page.
//! Run by `cargo test -p rustkit-engine --lib --features headless form_data_form_engine`.

use super::*;
use crate::script_net_tests::serve_routes;

const RECEIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-16/form-data-form-cft148.json");
const PAGE: &str = "<!doctype html><body><input id=outside form=f12 name=out value=O><form id=other><button id=ob name=ob>o</button></form></body>";

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

#[test]
fn new_form_data_answers_as_chrome_does() {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "Chrome/148.0.7778.216");
    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    rt().block_on(engine.load_url(view, Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap())).expect("load");
    let mut wrong = Vec::new();
    for case in receipt["cases"].as_array().unwrap() {
        let html = case["html"].as_str().unwrap();
        let src = if let Some(own) = case["src"].as_str() {
            own.to_string()
        } else {
            format!(
            "(function(){{var f=document.createElement('form');f.id='f12';f.innerHTML={};document.body.appendChild(f);\
             var r=Array.from(new FormData(f)).map(function(e){{var v=e[1];return e[0]+'='+(typeof v==='string'?JSON.stringify(v):\
             'File('+JSON.stringify(v.name)+','+v.size+','+v.type+')')}}).join(';');f.remove();return r}})()",
            serde_json::to_string(html).unwrap()
        )
        };
        let (label, src, want) = (
            case["name"].as_str().unwrap().to_string(),
            &src,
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
