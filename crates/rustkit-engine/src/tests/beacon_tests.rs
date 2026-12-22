//! `navigator.sendBeacon` reaches the network: a POST with its body, its
//! Content-Type and the page's cookies, as Chromium 143 sends it to a
//! loopback server (`POST /b2`, `content-type: text/plain;charset=UTF-8`,
//! `cookie: c=1`, body `hello`). It used to send nothing.
//!
//! A page engine (no presenter, no GPU surface), as the content thread
//! builds it.

use super::*;
use crate::script_net_tests::serve_routes;
use std::time::{Duration, Instant};

#[test]
fn a_beacon_is_posted_with_its_body_type_and_the_page_cookies() {
    let page = "<script>document.cookie = 'c=1; path=/'; \
                window.sent = navigator.sendBeacon('/ping?ei=1', 'hello');</script><p>page</p>";
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new_page(EngineConfig::default(), None, Arc::new(AtomicU64::new(0))).expect("engine");
    let id = engine.create_page_view(Bounds::new(0, 0, 800, 600)).expect("page view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.served("/ping?ei=1").is_empty() && Instant::now() < deadline {
        let _ = rt.block_on(engine.pump_live(id, 16));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(engine.execute_script(id, "String(window.sent)").unwrap(), "String(\"true\")");
    let served = server.served("/ping?ei=1");
    assert_eq!(served.len(), 1, "the beacon reached the server once");
    let head = served[0].head.to_ascii_lowercase();
    assert!(head.starts_with("post /ping?ei=1 "), "{head}");
    assert!(head.contains("\r\ncontent-type: text/plain;charset=utf-8\r\n"), "{head}");
    assert!(head.contains("\r\ncookie: c=1\r\n"), "{head}");
    assert!(head.contains("\r\ncontent-length: 5\r\n"), "{head}");
}

/// A beacon is fire-and-forget (Beacon §3.2, keepalive): it never holds the
/// load. Chromium 143, a page whose inline script beacons to an endpoint
/// answering after 3 s: `load` fires 4.7 ms after the script and `goto`
/// returns in 33 ms. Here the endpoint answers after 3 s (`delay=3000`); the
/// load must not wait for it.
#[test]
fn a_pending_beacon_does_not_delay_the_load() {
    let page = "<script>window.sent = navigator.sendBeacon('/slow-beacon?delay=3000', 'x'); \
                addEventListener('load', function () { window.loaded = true; });</script><p>page</p>";
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let (mut engine, id, rt) = live_engine();
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let began = Instant::now();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    let took = began.elapsed();
    assert_eq!(engine.execute_script(id, "String(window.sent && window.loaded)").unwrap(), "String(\"true\")");
    assert!(took < Duration::from_millis(1500), "the load waited for the beacon: {took:?}");
}

fn live_engine() -> (Engine, EngineViewId, tokio::runtime::Runtime) {
    let mut engine = Engine::new_page(
        EngineConfig { post_load_requests_live: true, ..EngineConfig::default() },
        None,
        Arc::new(AtomicU64::new(0)),
    )
    .expect("engine");
    let id = engine.create_page_view(Bounds::new(0, 0, 800, 600)).expect("page view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    (engine, id, rt)
}

/// When `/landed` was asked for (the beacon's second hop).
// The detach test serves through error_page_script_tests, a headless-only module.
#[cfg(feature = "headless")]
static LANDED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

#[cfg(feature = "headless")]
fn hop_site(path: &str, _: &str) -> (u16, &'static str, Vec<(&'static str, &'static str)>, String) {
    match path {
        "/" => (200, "text/html", vec![], "<script>window.sent = navigator.sendBeacon('/hop', 'x');</script><p>page</p>".into()),
        // Answered well after the test has left the page.
        "/hop" => {
            std::thread::sleep(Duration::from_millis(1500));
            (307, "text/plain", vec![("Location", "/landed")], String::new())
        }
        "/landed" => {
            *LANDED.lock().unwrap() = Some(Instant::now());
            (204, "text/plain", vec![], String::new())
        }
        _ => (404, "text/plain", vec![], String::new()),
    }
}

/// A beacon outlives its page (Beacon §3.2; Chromium 143 answers it after
/// the page has gone to about:blank). `/hop` answers with a 307 to
/// `/landed` 1.5 s after the beacon is sent; the test replaces the document
/// right after the load and never turns the live loop again. Only a request
/// task that survived the teardown follows the redirect, so `/landed` must
/// be reached, and only after the teardown. (Checking that the server
/// answered the first request proved nothing: the server answers whether
/// or not the page side is still listening.)
#[test]
#[cfg(feature = "headless")]
fn a_beacon_outlives_the_page_it_was_sent_from() {
    *LANDED.lock().unwrap() = None;
    let server = crate::error_page_script_tests::serve(hop_site);
    let (mut engine, id, rt) = live_engine();
    rt.block_on(engine.load_url(id, server.url("/"))).expect("load_url");
    assert_eq!(engine.execute_script(id, "String(window.sent)").unwrap(), "String(\"true\")");
    engine.load_html(id, "<p>next</p>").unwrap();
    let torn_down = Instant::now();
    let deadline = torn_down + Duration::from_secs(10);
    while LANDED.lock().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let landed = LANDED.lock().unwrap().expect("the beacon's redirect was never followed: its task died with the page");
    assert!(landed > torn_down, "the beacon landed before the teardown");
    assert!(server.requests().iter().any(|(target, _)| target == "/hop"));
}
