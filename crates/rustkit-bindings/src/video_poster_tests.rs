//! `HTMLVideoElement.poster` (HTML §4.8.9): a reflected URL attribute, on video only. Vimeo's player reads and writes
//! `video.poster`; without the accessor it was an expando and `setAttribute('poster')` never showed. Pinned to Chrome for
//! Testing 148.0.7778.216 (`docs/diagnostics/2026-12-16/video-poster-cft148.json`, probe beside it; the receipt's origin is
//! its local server, swapped here for this page's). Run by `cargo test -p rustkit-bindings --lib video_poster`.
use super::*;

const RECEIPT: &str = include_str!("../../../docs/diagnostics/2026-12-16/video-poster-cft148.json");
const CHROME_ORIGIN_PREFIX: &str = "http://127.0.0.1:";

fn bound() -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><head></head><body></body></html>").unwrap())).unwrap();
    b.set_location(&url::Url::parse("http://127.0.0.1:1/").unwrap()).unwrap();
    b
}

fn ev(b: &DomBindings, script: &str) -> String {
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    }
}

/// The receipt's value with its server's port replaced by this page's (1).
fn pinned(name: &str) -> (String, String) {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "Chrome/148.0.7778.216");
    let case = receipt["cases"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap();
    let value = case["value"].as_str().unwrap();
    let value = match value.find(CHROME_ORIGIN_PREFIX) {
        Some(at) => {
            let rest = &value[at + CHROME_ORIGIN_PREFIX.len()..];
            let end = rest.find('/').unwrap();
            format!("{}{}1{}", &value[..at], CHROME_ORIGIN_PREFIX, &rest[end..])
        }
        None => value.to_string(),
    };
    (case["src"].as_str().unwrap().to_string(), value)
}

#[test]
fn poster_reflects_as_chrome_does() {
    let b = bound();
    for name in [
        "inProto", "inElementProto", "defaultEmpty", "setProp", "setAttrRel", "setAttrAbs", "setAttrEmpty", "setNull",
        "removeAttr", "descriptor", "audioHas",
    ] {
        let (src, want) = pinned(name);
        assert_eq!(ev(&b, &src), want, "{name}: {src}");
    }
}
