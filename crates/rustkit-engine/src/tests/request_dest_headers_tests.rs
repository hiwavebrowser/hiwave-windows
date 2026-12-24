//! REQUEST-DEST-HEADERS: every request carries the Fetch Metadata and `Accept`
//! of what it is for, as Chrome 148 sends them, not a top-level navigation's.
//!
//! Before this, the transport's navigation defaults went on everything a page
//! asked for: a stylesheet, a script, an XHR all said `Sec-Fetch-Dest:
//! document`, `Sec-Fetch-Mode: navigate`, `Sec-Fetch-Site: none`,
//! `Sec-Fetch-User: ?1`, `Upgrade-Insecure-Requests: 1` and the HTML
//! `Accept`. A server enforcing a Fetch Metadata resource-isolation policy
//! refuses such requests; any server may answer them as page loads.
//!
//! Expected values: Chrome for Testing 148.0.7778.216 against the same kind of
//! loopback page (docs/diagnostics/2026-12-16/request-dest-headers/
//! chrome-148.json, probe.py). Two deliberate differences: an image's `Accept`
//! leaves out `image/avif` (no decoder; `IMAGE_ACCEPT`), and the document's
//! `Accept` is unchanged (no `image/apng`, no `application/signed-exchange`).
//!
//! A page engine (no presenter, no GPU surface), as the content thread builds it.

use super::*;
use crate::script_net_tests::serve_byte_routes;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49,
    0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c,
    0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

const PAGE: &str = r#"<!doctype html><html><head>
<link rel="stylesheet" href="/r/style.css">
<style>@font-face{font-family:P;src:url(/r/font.woff2) format("woff2")} body{font-family:P}</style>
<script src="/r/classic.js"></script>
<script type="module" src="/r/module.js"></script>
</head><body>probe text
<img src="/r/img.png">
<script>
var s = new XMLHttpRequest(); s.open('GET', '/r/xhr-sync', false); s.send();
var h = new XMLHttpRequest(); h.open('GET', '/r/xhr-accept', false); h.setRequestHeader('Accept', 'application/json'); h.send();
fetch('/r/fetch-default');
fetch('/r/fetch-same-origin', {mode: 'same-origin'});
fetch('/r/fetch-no-cors', {mode: 'no-cors'});
fetch('/r/fetch-accept', {headers: {'Accept': 'application/json'}});
</script></body></html>"#;

fn engine() -> (Engine, EngineViewId) {
    let mut engine = Engine::new_page(EngineConfig::default(), None, Arc::new(AtomicU64::new(0))).expect("engine");
    let id = engine.create_page_view(Bounds::new(0, 0, 800, 600)).expect("page view");
    (engine, id)
}

/// The header `name` of a request head, lowercase match.
fn header(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
    })
}

/// Load the probe page; returns the head of the first request for each path.
fn probe() -> std::collections::HashMap<String, String> {
    let server = serve_byte_routes(vec![
        ("/page", "text/html", PAGE.as_bytes().to_vec()),
        ("/r/style.css", "text/css", b"p{}".to_vec()),
        ("/r/classic.js", "text/javascript", b"var c = 1;".to_vec()),
        ("/r/module.js", "text/javascript", b"export const m = 1;".to_vec()),
        ("/r/img.png", "image/png", PNG.to_vec()),
        ("/r/font.woff2", "font/woff2", b"wOF2".to_vec()),
    ]);
    let (mut engine, id) = engine();
    let url = Url::parse(&format!("http://127.0.0.1:{}/page", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    let paths = [
        "/page", "/r/style.css", "/r/classic.js", "/r/module.js", "/r/img.png", "/r/font.woff2",
        "/r/xhr-sync", "/r/xhr-accept", "/r/fetch-default", "/r/fetch-same-origin", "/r/fetch-no-cors",
        "/r/fetch-accept",
    ];
    paths
        .iter()
        .filter_map(|p| server.served(p).first().map(|r| (p.to_string(), r.head.clone())))
        .collect()
}

/// (dest, mode, site, user, upgrade-insecure-requests, accept) as sent.
fn metadata(head: &str) -> [Option<String>; 6] {
    [
        header(head, "sec-fetch-dest"),
        header(head, "sec-fetch-mode"),
        header(head, "sec-fetch-site"),
        header(head, "sec-fetch-user"),
        header(head, "upgrade-insecure-requests"),
        header(head, "accept"),
    ]
}

fn want(dest: &str, mode: &str, site: &str, user: bool, upgrade: bool, accept: &str) -> [Option<String>; 6] {
    [
        Some(dest.into()),
        Some(mode.into()),
        Some(site.into()),
        user.then(|| "?1".into()),
        upgrade.then(|| "1".into()),
        Some(accept.into()),
    ]
}

const DOC_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8";

#[test]
fn each_destination_sends_chrome_148s_fetch_metadata_and_accept() {
    let seen = probe();
    let row = |path: &str| metadata(seen.get(path).unwrap_or_else(|| panic!("{path} was not requested: {:?}", seen.keys())));
    // The navigation the user started: unchanged.
    assert_eq!(row("/page"), want("document", "navigate", "none", true, true, DOC_ACCEPT));
    assert_eq!(row("/r/style.css"), want("style", "no-cors", "same-origin", false, false, "text/css,*/*;q=0.1"));
    assert_eq!(row("/r/classic.js"), want("script", "no-cors", "same-origin", false, false, "*/*"));
    assert_eq!(row("/r/module.js"), want("script", "cors", "same-origin", false, false, "*/*"));
    assert_eq!(row("/r/img.png"), want("image", "no-cors", "same-origin", false, false, IMAGE_ACCEPT));
    assert_eq!(row("/r/font.woff2"), want("font", "cors", "same-origin", false, false, "*/*"));
    assert_eq!(row("/r/xhr-sync"), want("empty", "cors", "same-origin", false, false, "*/*"));
    assert_eq!(row("/r/fetch-default"), want("empty", "cors", "same-origin", false, false, "*/*"));
    assert_eq!(row("/r/fetch-same-origin"), want("empty", "same-origin", "same-origin", false, false, "*/*"));
    assert_eq!(row("/r/fetch-no-cors"), want("empty", "no-cors", "same-origin", false, false, "*/*"));
}

/// An iframe's document (nested browsing contexts, `HIWAVE_NESTED_CONTEXTS=1`; off by default, so
/// the main probe's frame is not fetched).
#[test]
fn an_iframe_is_fetched_as_a_nested_navigation() {
    let server = serve_byte_routes(vec![
        ("/parent", "text/html", b"<!doctype html><iframe src='/r/frame.html'></iframe>".to_vec()),
        ("/r/frame.html", "text/html", b"<p>frame</p>".to_vec()),
    ]);
    let mut engine = EngineBuilder::new().nested_contexts(true).build_page(Arc::new(AtomicU64::new(0))).expect("page engine");
    let id = engine.create_page_view(Bounds::new(0, 0, 800, 600)).expect("page view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let url = Url::parse(&format!("http://127.0.0.1:{}/parent", server.port)).unwrap();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    for _ in 0..200 {
        if !server.served("/r/frame.html").is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rt.block_on(engine.pump_live(id, 20));
    }
    let head = server.served("/r/frame.html").first().map(|r| r.head.clone()).expect("the frame was not requested");
    assert_eq!(metadata(&head), want("iframe", "navigate", "same-origin", false, true, DOC_ACCEPT));
}

#[test]
fn an_accept_the_page_set_is_never_replaced() {
    let seen = probe();
    for path in ["/r/xhr-accept", "/r/fetch-accept"] {
        let head = seen.get(path).unwrap_or_else(|| panic!("{path} was not requested"));
        assert_eq!(header(head, "accept").as_deref(), Some("application/json"), "{path}: {head}");
        assert_eq!(header(head, "sec-fetch-dest").as_deref(), Some("empty"), "{path}: {head}");
    }
}
