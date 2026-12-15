//! One network identity (docs/NETWORK_IDENTITY.md): the `User-Agent` a
//! document's request carries is the `navigator.userAgent` its scripts read,
//! and the profile's client hints ride with the profile's UA only. Chromium
//! 143 to a loopback server sends `sec-ch-ua`, `sec-ch-ua-mobile` and
//! `sec-ch-ua-platform` with its UA, and its page reads the same UA.
//!
//! A page engine (no presenter, no GPU surface), as the content thread
//! builds it.

use super::*;
use crate::script_net_tests::serve_routes;

fn engine_with(config: EngineConfig) -> (Engine, EngineViewId) {
    let mut engine = Engine::new_page(config, None, Arc::new(AtomicU64::new(0))).expect("engine");
    let id = engine.create_page_view(Bounds::new(0, 0, 800, 600)).expect("page view");
    (engine, id)
}

fn js(engine: &mut Engine, id: EngineViewId, script: &str) -> String {
    let out = engine
        .execute_script(id, &format!("String(eval({script:?}))"))
        .expect("script");
    out.strip_prefix("String(\"")
        .and_then(|s| s.strip_suffix("\")"))
        .map(|s| s.replace("\\\"", "\""))
        .unwrap_or(out)
}

/// The document request's header `name` (lowercased match), as served.
fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
    })
}

fn load(engine: &mut Engine, id: EngineViewId) -> String {
    let server = serve_routes(vec![("/", "text/html", "<p>id</p>".to_string())]);
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    let served = server.served("/");
    assert_eq!(served.len(), 1);
    served[0].head.clone()
}

#[test]
fn the_default_engine_sends_and_reports_the_profile() {
    let (mut engine, id) = engine_with(EngineConfig::default());
    let head = load(&mut engine, id);
    let ua = identity::user_agent();
    assert_eq!(header(&head, "user-agent").as_deref(), Some(ua), "{head}");
    assert_eq!(header(&head, "sec-ch-ua"), Some(identity::sec_ch_ua()), "{head}");
    assert_eq!(header(&head, "sec-ch-ua-mobile").as_deref(), Some("?0"), "{head}");
    assert_eq!(js(&mut engine, id, "navigator.userAgent"), ua);
    assert_eq!(js(&mut engine, id, "navigator.vendor"), "Google Inc.");
    // Loopback http is a secure context: the page's brands are the header's.
    assert_eq!(
        js(&mut engine, id, "navigator.userAgentData.brands.map(function (b) { return '\"' + b.brand + '\";v=\"' + b.version + '\"'; }).join(', ')"),
        identity::sec_ch_ua()
    );
}

#[test]
fn a_configured_user_agent_is_sent_and_reported_without_hints() {
    let config = EngineConfig { user_agent: "TestAgent/1.0".to_string(), ..EngineConfig::default() };
    let (mut engine, id) = engine_with(config);
    let head = load(&mut engine, id);
    assert_eq!(header(&head, "user-agent").as_deref(), Some("TestAgent/1.0"), "{head}");
    assert_eq!(header(&head, "sec-ch-ua"), None, "{head}");
    assert_eq!(js(&mut engine, id, "navigator.userAgent"), "TestAgent/1.0");
    assert_eq!(js(&mut engine, id, "String(navigator.userAgentData)"), "undefined");
}
