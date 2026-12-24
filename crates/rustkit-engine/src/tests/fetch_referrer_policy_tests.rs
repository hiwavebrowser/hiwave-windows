//! FETCH-REFERRER-POLICY: a page script's requests (fetch(), XHR) follow the
//! page's referrer policy, and a fetch's own `referrerPolicy` and `referrer`
//! as Chrome 148 does. Before this a `no-referrer` page still sent its URL to
//! every server its scripts reached, under the default policy.
//!
//! Expected values: Chrome for Testing 148.0.7778.216 against the same kind of
//! loopback page (docs/diagnostics/2026-12-16/fetch-referrer-policy/
//! chrome-148-fetch-referrer-policy.json, fetch_referrer_probe.mjs).
//! Run by `cargo test -p rustkit-engine --lib fetch_referrer_policy_tests`.

use super::*;
use crate::script_net_tests::serve_byte_routes;

const PAGE: &str = r#"<!doctype html><html><head>
<meta name="referrer" content="no-referrer">
</head><body>
<script>
var s = new XMLHttpRequest(); s.open('GET', '/r/xhr-sync', false); s.send();
var a = new XMLHttpRequest(); a.open('GET', '/r/xhr-async'); a.send();
fetch('/r/fetch');
fetch('/r/fetch-option', {referrerPolicy: 'unsafe-url'});
fetch('/r/fetch-init', {referrer: '/r/other?x=1', referrerPolicy: 'unsafe-url'});
fetch('/r/fetch-foreign-init', {referrer: 'http://elsewhere.test/spoof', referrerPolicy: 'unsafe-url'});
</script></body></html>"#;

fn engine() -> (Engine, EngineViewId) {
    let mut engine = Engine::new_page(EngineConfig::default(), None, Arc::new(AtomicU64::new(0))).expect("engine");
    let id = engine.create_page_view(Bounds::new(0, 0, 800, 600)).expect("page view");
    (engine, id)
}

/// The Referer of a request head, if any.
fn referer(head: &str) -> Option<String> {
    head.lines().skip(1).find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.trim().eq_ignore_ascii_case("referer").then(|| v.trim().to_string())
    })
}

#[test]
fn a_pages_scripts_follow_its_referrer_policy_and_their_own() {
    let server = serve_byte_routes(vec![("/page?q=1", "text/html", PAGE.as_bytes().to_vec())]);
    let (mut engine, id) = engine();
    let page = format!("http://127.0.0.1:{}/page?q=1", server.port);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(id, Url::parse(&page).unwrap())).expect("load_url");
    let sent = |path: &str| {
        let served = server.served(path);
        assert_eq!(served.len(), 1, "{path} went out once");
        referer(&served[0].head)
    };
    // The page's <meta name=referrer content=no-referrer>: none.
    assert_eq!(sent("/r/xhr-sync"), None);
    assert_eq!(sent("/r/xhr-async"), None);
    assert_eq!(sent("/r/fetch"), None);
    // The request's own policy wins over the page's.
    assert_eq!(sent("/r/fetch-option").as_deref(), Some(page.as_str()));
    // A same-origin `referrer` is sent as given; another origin's is the page.
    let other = format!("http://127.0.0.1:{}/r/other?x=1", server.port);
    assert_eq!(sent("/r/fetch-init").as_deref(), Some(other.as_str()));
    assert_eq!(sent("/r/fetch-foreign-init").as_deref(), Some(page.as_str()));
}

/// #1989 R2: a `<meta name=referrer>` that script inserts applies at once, as in Chrome, to the
/// requests that follow it: in the same inline script (fetch and synchronous XHR) and in a timer.
const INSERTED: &str = r#"<!doctype html><html><head></head><body>
<script>
function meta(policy) { var m = document.createElement('meta'); m.name = 'referrer'; m.content = policy; document.head.appendChild(m); }
meta('no-referrer');
var s = new XMLHttpRequest(); s.open('GET', '/r/inserted-sync', false); s.send();
fetch('/r/inserted-fetch');
setTimeout(function () { meta('origin'); fetch('/r/timer-fetch'); }, 10);
</script></body></html>"#;

#[test]
fn a_meta_referrer_that_script_inserts_applies_to_the_requests_after_it() {
    let server = serve_byte_routes(vec![("/page?q=1", "text/html", INSERTED.as_bytes().to_vec())]);
    let (mut engine, id) = engine();
    let page = format!("http://127.0.0.1:{}/page?q=1", server.port);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(id, Url::parse(&page).unwrap())).expect("load_url");
    let sent = |path: &str| {
        let served = server.served(path);
        assert_eq!(served.len(), 1, "{path} went out once");
        referer(&served[0].head)
    };
    assert_eq!(sent("/r/inserted-sync"), None);
    assert_eq!(sent("/r/inserted-fetch"), None);
    let origin = format!("http://127.0.0.1:{}/", server.port);
    assert_eq!(sent("/r/timer-fetch").as_deref(), Some(origin.as_str()));
}

/// META-REFERRER-STICKY: the policy a meta sets is kept when the meta goes, and the last one set in
/// time wins over the last in the tree (Chrome 148, docs/diagnostics/2026-12-17/meta-referrer-sticky:
/// `inserted-no-referrer-then-removed`, `inserted-before-parsed`).
const STICKY: &str = r#"<!doctype html><html><head>
<meta id="m0" name="referrer" content="unsafe-url">
</head><body>
<script>
function make(policy) { var m = document.createElement('meta'); m.name = 'referrer'; m.content = policy; return m; }
document.head.appendChild(make('no-referrer')).remove();
fetch('/r/after-removed');
// A fetch takes the policy when it leaves, after this turn's microtasks: the next step waits for a timer.
setTimeout(function () {
  document.head.insertBefore(make('origin'), document.head.firstChild);
  document.head.appendChild(make('no-referrer')).remove();
  document.head.insertBefore(make('unsafe-url'), document.head.firstChild);
  fetch('/r/inserted-first');
}, 10);
</script></body></html>"#;

#[test]
fn a_meta_referrer_policy_is_kept_when_its_meta_goes_and_the_last_set_wins() {
    let server = serve_byte_routes(vec![("/page?q=1", "text/html", STICKY.as_bytes().to_vec())]);
    let (mut engine, id) = engine();
    let page = format!("http://127.0.0.1:{}/page?q=1", server.port);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(id, Url::parse(&page).unwrap())).expect("load_url");
    let sent = |path: &str| {
        let served = server.served(path);
        assert_eq!(served.len(), 1, "{path} went out once");
        referer(&served[0].head)
    };
    // The inserted no-referrer was removed again: its policy holds (Chrome: none).
    assert_eq!(sent("/r/after-removed"), None);
    // unsafe-url, set last though first in the tree, wins over the no-referrer after it.
    assert_eq!(sent("/r/inserted-first").as_deref(), Some(page.as_str()));
    // And the engine's own subresource requests see the same policy.
    assert_eq!(engine.subresource_referrer(id).policy, "unsafe-url".parse().unwrap());
}
