//! Row LINK-STYLESHEET-CSSRULES: a `<link rel=stylesheet>`'s CSSOM sheet
//! has the rules of the sheet it loaded (CSSOM §6.1: the sheet's CSS rules
//! are its parsed text). temu.com reads `cssRules.length` of each of its 9
//! linked sheets, finds 0 on HiWave, logs a `css_link_error` for each and
//! fetches all 9 again from a backup CDN.
//!
//! Chrome 148 (measurement seat, the row's probe), probe.css =
//! `.sentinel{color:rgb(1,2,3);width:17px}`:
//! - `<link rel=stylesheet href=probe.css>`: `document.styleSheets[0]
//!   .cssRules.length === 1`, `cssRules[0].selectorText === '.sentinel'`,
//!   in the link's `onload` and after the load. HiWave before this row: 0.
//! - the same rule in a `<style>`: 1 on both.
//! - a cross-origin sheet fetched without CORS: reading `cssRules` throws
//!   a `SecurityError` (CSSOM §6.1 "origin-clean flag").

use super::*;
use crate::script_net_tests::{serve_routes, Server};

const PROBE: &str = ".sentinel{color:rgb(1,2,3);width:17px}";

type Runtime = tokio::runtime::Runtime;

/// `page` served at `http://<host>:<port>/` with `/probe.css` beside it;
/// `host` is `127.0.0.1` or `localhost` (two origins on one server).
fn served(page: &str, host: &str) -> (Engine, EngineViewId, Server, Runtime) {
    let server = serve_routes(vec![("/", "text/html", page.to_string()), ("/probe.css", "text/css", PROBE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let url = Url::parse(&format!("http://{host}:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    (engine, view, server, rt)
}

fn read(engine: &mut Engine, view: EngineViewId, script: &str) -> String {
    let got = engine.execute_script(view, &format!("String({script})")).expect("script");
    got.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&got).to_string()
}

/// Live turns until `window.__seen` is set or two seconds pass.
fn pump_until_seen(rt: &Runtime, engine: &mut Engine, view: EngineViewId) -> String {
    let start = std::time::Instant::now();
    loop {
        rt.block_on(engine.pump_live(view, start.elapsed().as_millis() as u64));
        let got = read(engine, view, "window.__seen");
        if got != "undefined" || start.elapsed() > std::time::Duration::from_secs(2) {
            return got;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// What script reads of the first sheet's rules: `length selectorText`,
/// or the name of what reading them threw.
const RULES: &str = "(function () { try { var r = document.styleSheets[0].cssRules; \
    return r.length + ' ' + (r[0] ? r[0].selectorText : '-'); } catch (e) { return 'threw ' + e.name; } })()";

#[test]
fn a_link_sheet_has_its_rules_after_the_load() {
    let (mut engine, view, _server, _rt) = served(
        "<!doctype html><html><head><link rel=stylesheet href=probe.css></head>\
         <body><div class=sentinel></div></body></html>",
        "127.0.0.1",
    );
    assert_eq!(read(&mut engine, view, RULES), "1 .sentinel");
    assert_eq!(read(&mut engine, view, "document.styleSheets[0].rules.length"), "1");
    // The rule's declarations are the sheet's.
    assert_eq!(read(&mut engine, view, "document.styleSheets[0].cssRules[0].style.width"), "17px");
    // The rules apply (they did before this row too).
    assert_eq!(read(&mut engine, view, "getComputedStyle(document.querySelector('.sentinel')).color"), "rgb(1, 2, 3)");
}

#[test]
fn a_link_sheet_has_its_rules_in_the_links_onload() {
    let (mut engine, view, _server, rt) = served(
        &format!(
            "<!doctype html><html><head><link rel=stylesheet href=probe.css \
             onload=\"window.__seen = {}\"></head><body></body></html>",
            RULES.replace('"', "&quot;")
        ),
        "127.0.0.1",
    );
    assert_eq!(pump_until_seen(&rt, &mut engine, view), "1 .sentinel");
}

#[test]
fn a_link_sheet_has_its_rules_in_the_windows_onload() {
    let (mut engine, view, _server, rt) = served(
        &format!(
            "<!doctype html><html><head><link rel=stylesheet href=probe.css>\
             <script>window.onload = function () {{ window.__seen = {RULES}; }};</script></head><body></body></html>"
        ),
        "127.0.0.1",
    );
    assert_eq!(pump_until_seen(&rt, &mut engine, view), "1 .sentinel");
}

/// The control: a `<style>` with the same rule (1 on both before this row).
#[test]
fn a_style_sheet_with_the_same_rule_has_it() {
    let (mut engine, view, _server, _rt) = served(
        &format!("<!doctype html><html><head><style>{PROBE}</style></head><body></body></html>"),
        "127.0.0.1",
    );
    assert_eq!(read(&mut engine, view, RULES), "1 .sentinel");
}

/// A sheet from another origin, fetched without CORS: its rules are not
/// script's to read. The page is on `127.0.0.1`; the sheet is another
/// origin's answer put in the loader's memory cache (the engine's network
/// rule lets a page at a private address reach only its own origin, so a
/// second test server cannot stand in for it).
#[test]
fn a_cross_origin_link_sheets_rules_throw_a_security_error() {
    let server = serve_routes(vec![(
        "/",
        "text/html",
        "<!doctype html><html><head><link rel=stylesheet href=http://other.test/probe.css></head>\
         <body><div class=sentinel></div></body></html>"
            .to_string(),
    )]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let far = Url::parse("http://other.test/probe.css").unwrap();
    let mut headers = http::HeaderMap::new();
    headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/css"));
    let now = std::time::Instant::now();
    engine.loader.cache().put(
        rustkit_net::CacheKey::new(&far),
        rustkit_net::CachedResponse {
            status: http::StatusCode::OK,
            headers,
            body: PROBE.as_bytes().to_vec().into(),
            cached_at: now,
            expires_at: now + std::time::Duration::from_secs(600),
            size: PROBE.len(),
        },
    );
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    // The sheet loaded and applies; only its rules are hidden.
    assert_eq!(read(&mut engine, view, "getComputedStyle(document.querySelector('.sentinel')).width"), "17px");
    assert_eq!(read(&mut engine, view, RULES), "threw SecurityError");
    assert_eq!(
        read(
            &mut engine,
            view,
            "(function () { try { document.styleSheets[0].insertRule('.x{}', 0); return 'inserted'; } \
             catch (e) { return 'threw ' + e.name; } })()"
        ),
        "threw SecurityError"
    );
}

/// A link a script inserts: its sheet lands on a live turn, and its
/// `onload` sees the rules (the live path publishes as the load does).
#[test]
fn an_inserted_link_sheet_has_its_rules_in_its_onload() {
    let (mut engine, view, _server, rt) =
        served("<!doctype html><html><head></head><body></body></html>", "127.0.0.1");
    engine
        .execute_script(
            view,
            &format!(
                "var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'probe.css'; \
                 l.onload = function () {{ window.__seen = {RULES}; }}; document.head.appendChild(l);"
            ),
        )
        .expect("insert");
    assert_eq!(pump_until_seen(&rt, &mut engine, view), "1 .sentinel");
}

/// A `data:` sheet (#1687 R1 nit 1): a `data:` fetch is a basic response,
/// so the sheet is origin-clean and its rules readable, though a `data:`
/// URL's origin is opaque. Chrome 148: `1 .sentinel`, no throw.
#[test]
fn a_data_url_link_sheet_has_its_rules() {
    let (mut engine, view, _server, _rt) = served(
        "<!doctype html><html><head>\
         <link rel=stylesheet href=\"data:text/css,.sentinel{color:rgb(1,2,3);width:17px}\"></head>\
         <body><div class=sentinel></div></body></html>",
        "127.0.0.1",
    );
    assert_eq!(read(&mut engine, view, "getComputedStyle(document.querySelector('.sentinel')).width"), "17px");
    assert_eq!(read(&mut engine, view, RULES), "1 .sentinel");
}
