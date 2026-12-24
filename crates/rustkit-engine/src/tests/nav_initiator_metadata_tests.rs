//! NAV-INITIATOR-METADATA: a navigation says who started it, as Chrome 148 does.
//!
//! Chrome for Testing 148.0.7778.216 on the REQUEST-DEST-HEADERS probe
//! (docs/diagnostics/2026-12-16/request-dest-headers/chrome-148.json; its `/link`, `/click` and `/form`
//! pages are clicked with a trusted click):
//!
//! | navigation | Sec-Fetch-Site | Sec-Fetch-User |
//! |---|---|---|
//! | typed (`/nav`) | none | ?1 |
//! | a script's, no gesture (`/r/script-nav.html`) | same-origin | absent |
//! | a link the user clicked (`/r/link-nav.html`) | same-origin | ?1 |
//! | a click handler's `location` (`/r/click-nav.html`) | same-origin | ?1 |
//! | a GET form the user submitted (`/r/form-nav.html`) | same-origin | ?1 |
//!
//! Before, every one read `none` / `?1`: the navigation request had no initiator. The pages are the
//! probe's; the server answers each `/r/*-nav.html` with the headers it saw. The Referer is the page's
//! full URL (same origin, the default policy).
//!
//! The element's referrer policy (#1964 R1; the same probe's `/link-noref`, `/link-nrp`, `/link-origin`,
//! `/link-meta-nrp`, `/form-noref` and `/form-post-noref`): a link's `rel=noreferrer` or
//! `referrerpolicy=no-referrer` sends no Referer, `referrerpolicy=origin` sends the page's origin, and the
//! page's `<meta name=referrer>` holds for a plain link. Sec-Fetch-Site stays `same-origin` in each: the
//! initiator is still the page. A form's `rel=noreferrer` changes nothing in Chrome 148 (GET or POST).
//! A script's `a.click()` on a `rel=noreferrer` link (`/script-click-noref`): same-origin, no User, no Referer.
//!
//! Runs in the engine headless lib suite (gate stage 1).

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

const BLOCK: &str = "display:block;width:400px;height:300px;margin:0";

fn page(path: &str) -> Option<String> {
    Some(match path {
        "/nav" => "<!doctype html><p>nav</p><script>location.href = '/r/script-nav.html';</script>".into(),
        "/link" => format!(r#"<!doctype html><body style="margin:0"><a href="/r/link-nav.html" style="{BLOCK}">link</a>"#),
        "/click" => format!(
            r#"<!doctype html><body style="margin:0"><button style="{BLOCK}" onclick="location.href='/r/click-nav.html'">go</button>"#
        ),
        "/form" => format!(
            r#"<!doctype html><body style="margin:0"><form action="/r/form-nav.html"><input type=hidden name=q value=1><button style="{BLOCK}">go</button></form>"#
        ),
        "/link-noref" => link(r#"rel=noreferrer href="/r/link-noref-nav.html""#),
        "/link-nrp" => link(r#"referrerpolicy=no-referrer href="/r/link-nrp-nav.html""#),
        "/link-origin" => link(r#"referrerpolicy=origin href="/r/link-origin-nav.html""#),
        "/link-meta-nrp" => format!(
            r#"<!doctype html><meta name=referrer content=no-referrer><body style="margin:0"><a href="/r/link-meta-nrp-nav.html" style="{BLOCK}">link</a>"#
        ),
        "/form-noref" => format!(
            r#"<!doctype html><body style="margin:0"><form rel=noreferrer action="/r/form-noref-nav.html"><input type=hidden name=q value=1><button style="{BLOCK}">go</button></form>"#
        ),
        "/form-post-noref" => format!(
            r#"<!doctype html><body style="margin:0"><form method=post rel=noreferrer action="/r/form-post-noref-nav.html"><input type=hidden name=q value=1><button style="{BLOCK}">go</button></form>"#
        ),
        "/script-click-noref" => r#"<!doctype html><a id=l rel=noreferrer href="/r/script-click-noref-nav.html">x</a><script>document.getElementById('l').click();</script>"#.into(),
        // A link whose click listener has script click a rel=noreferrer link: the click's own link wins and
        // the listener's request is dropped. A form the page submits by script afterwards is its own.
        "/stale" => format!(
            r#"<!doctype html><body style="margin:0"><a href="/r/stale-link-nav.html" onclick="document.getElementById('n').click()" style="{BLOCK}">a</a><a id=n rel=noreferrer href="/r/stale-n-nav.html"></a><form id=f action="/r/stale-form-nav.html"><input type=hidden name=q value=1></form>"#
        ),
        _ => return None,
    })
}

fn link(attrs: &str) -> String {
    format!(r#"<!doctype html><body style="margin:0"><a {attrs} style="{BLOCK}">link</a>"#)
}

fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&head).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
                let header = |name: &str| {
                    head.lines()
                        .skip(1)
                        .find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(name)))
                        .map(|(_, v)| v.trim().to_string())
                        .unwrap_or_else(|| "-".into())
                };
                let body = page(&path).unwrap_or_else(|| {
                    format!(
                        "<!doctype html><pre id=r>site={} user={} referer={}</pre>",
                        header("sec-fetch-site"),
                        header("sec-fetch-user"),
                        header("referer")
                    )
                });
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            });
        }
    });
    port
}

struct Probe {
    engine: Engine,
    view: EngineViewId,
    rt: tokio::runtime::Runtime,
    port: u16,
    /// What the last click asked the embedder to load (a link or a form), as the app takes it.
    clicked: Option<String>,
}

impl Probe {
    fn new() -> Self {
        let port = serve();
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        Probe { engine, view, rt, port, clicked: None }
    }
    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://127.0.0.1:{}{path}", self.port)).unwrap()
    }
    fn load(&mut self, url: Url) {
        self.rt.block_on(self.engine.load_url(self.view, url)).expect("loads");
    }
    /// Follow the navigation the page asked for, as the app does (a click's own first, else a script's),
    /// and return what the server saw.
    fn follow(&mut self) -> String {
        let next = self
            .clicked
            .take()
            .or_else(|| self.engine.take_script_navigation(self.view))
            .expect("the page asked to navigate");
        self.load(Url::parse(&next).unwrap());
        let got = self
            .engine
            .execute_script(self.view, "document.getElementById('r') ? document.getElementById('r').textContent : 'NO ECHO'")
            .unwrap();
        got.trim_start_matches("String(\"").trim_end_matches("\")").to_string()
    }
    /// A user's click at (50, 50): the press and the release, trusted.
    fn click(&mut self) {
        self.engine.mouse_down_at_point(self.view, 50.0, 50.0);
        self.clicked = self.engine.click_at_point(self.view, 50.0, 50.0).navigate;
    }
}

#[test]
fn a_typed_navigation_reads_none_and_user() {
    let mut p = Probe::new();
    let url = p.url("/r/typed.html");
    p.load(url);
    let got = p.engine.execute_script(p.view, "document.getElementById('r').textContent").unwrap();
    assert!(got.contains("site=none user=?1 referer=-"), "{got}");
}

#[test]
fn a_scripts_navigation_without_a_gesture_reads_its_relation_and_no_user() {
    let mut p = Probe::new();
    let page = p.url("/nav");
    p.load(page.clone());
    assert_eq!(p.follow(), format!("site=same-origin user=- referer={page}"));
}

#[test]
fn a_link_the_user_clicked_reads_its_relation_and_user() {
    let mut p = Probe::new();
    let page = p.url("/link");
    p.load(page.clone());
    p.click();
    assert_eq!(p.follow(), format!("site=same-origin user=?1 referer={page}"));
}

#[test]
fn a_click_handlers_location_change_reads_its_relation_and_user() {
    let mut p = Probe::new();
    let page = p.url("/click");
    p.load(page.clone());
    p.click();
    assert_eq!(p.follow(), format!("site=same-origin user=?1 referer={page}"));
}

#[test]
fn a_get_form_the_user_submitted_reads_its_relation_and_user() {
    let mut p = Probe::new();
    let page = p.url("/form");
    p.load(page.clone());
    p.click();
    assert_eq!(p.follow(), format!("site=same-origin user=?1 referer={page}"));
}

/// Load `path`, click it as the user, follow, and return what the server saw.
fn clicked(path: &str) -> (String, Url) {
    let mut p = Probe::new();
    let page = p.url(path);
    p.load(page.clone());
    p.click();
    (p.follow(), page)
}

#[test]
fn a_noreferrer_link_sends_no_referer_and_keeps_its_relation() {
    assert_eq!(clicked("/link-noref").0, "site=same-origin user=?1 referer=-");
}

#[test]
fn a_no_referrer_policy_link_sends_no_referer_and_keeps_its_relation() {
    assert_eq!(clicked("/link-nrp").0, "site=same-origin user=?1 referer=-");
}

#[test]
fn an_origin_policy_link_sends_the_pages_origin() {
    let (got, page) = clicked("/link-origin");
    assert_eq!(got, format!("site=same-origin user=?1 referer={}", page.join("/").unwrap()));
}

#[test]
fn a_pages_no_referrer_meta_holds_for_a_plain_link() {
    assert_eq!(clicked("/link-meta-nrp").0, "site=same-origin user=?1 referer=-");
}

#[test]
fn a_forms_noreferrer_rel_changes_nothing_as_in_chrome_148() {
    for path in ["/form-noref", "/form-post-noref"] {
        let (got, page) = clicked(path);
        assert_eq!(got, format!("site=same-origin user=?1 referer={page}"), "{path}");
    }
}

#[test]
fn a_scripts_click_on_a_noreferrer_link_sends_no_referer() {
    let mut p = Probe::new();
    let page = p.url("/script-click-noref");
    p.load(page);
    assert_eq!(p.follow(), "site=same-origin user=- referer=-");
}

/// A link policy that went with a dropped request is not left for the page's next navigation.
#[test]
fn a_dropped_link_requests_policy_does_not_reach_a_later_form_submit() {
    let mut p = Probe::new();
    let page = p.url("/stale");
    p.load(page.clone());
    p.click();
    assert!(p.clicked.take().is_some_and(|u| u.ends_with("/r/stale-link-nav.html")), "the click's own link wins");
    p.engine.execute_script(p.view, "document.getElementById('f').requestSubmit()").unwrap();
    let got = p.follow();
    assert!(got.starts_with("site=same-origin ") && got.ends_with(&format!("referer={page}")), "{got}");
}
