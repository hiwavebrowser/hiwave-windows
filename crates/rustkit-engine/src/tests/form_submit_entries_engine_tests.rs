//! The entries a form SUBMISSION sends (HTML "constructing the entry list" for a navigation), on the engine's own Rust
//! builder (`Engine::form_submission`), which `new FormData(form)` does not share. Pinned to Chrome for Testing
//! 148.0.7778.216: `docs/diagnostics/2026-12-16/form-submit-entries-cft148.json` is the query a GET form sent for each
//! form of the FormData receipt (probe `form-submit-entries-probe.mjs` beside it: `requestSubmit` with the request
//! intercepted, validation off). Run by `cargo test -p rustkit-engine --lib --features headless form_submit_entries`.

use super::*;

const RECEIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-16/form-submit-entries-cft148.json");

#[test]
fn a_form_submission_sends_what_chrome_sends() {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "Chrome/148.0.7778.216");
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    let mut wrong = Vec::new();
    for case in receipt["cases"].as_array().unwrap() {
        let (name, html, want) = (
            case["name"].as_str().unwrap(),
            case["html"].as_str().unwrap(),
            case["value"].as_str().unwrap(),
        );
        if want.starts_with("THREW") || want == "NO NAVIGATION" {
            continue;
        }
        // The form is in the page's markup, as a parsed page's is.
        let page = receipt["page"].as_str().unwrap().replace(
            "</body>",
            &format!("<form id=f12 method=get action=\"http://x.test/go\">{html}</form></body>"),
        );
        engine.load_html(view, &page).expect("load");
        engine.views.get_mut(&view).unwrap().url = Some(Url::parse("http://x.test/").unwrap());
        let doc = engine.views[&view].document.clone().unwrap();
        let form = doc.get_element_by_id("f12").expect("the form");
        let submitter = case["sub"].as_bool().unwrap().then(|| doc.get_element_by_id("s").expect("s").id.raw());
        let got = match engine.form_submission(view, &form, submitter) {
            Some(sub) => Url::parse(&sub.url).unwrap().query().unwrap_or("").to_string(),
            None => "NO SUBMISSION".into(),
        };
        if got != want {
            wrong.push(format!("{name}: want {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} case(s) differ:\n{}", wrong.len(), wrong.join("\n"));
}
