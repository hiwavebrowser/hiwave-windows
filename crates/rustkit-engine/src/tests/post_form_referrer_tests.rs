//! POST-FORM-REFERRER: a POST navigation follows the page's referrer policy, as a GET does.
//!
//! Chrome for Testing 148.0.7778.216 (`post_referrer_probe.mjs`,
//! docs/diagnostics/2026-12-16/post-form-referrer/chrome-148-post-referrer.json): a form POST's Referer is
//! the page's policy applied to its target, as for a GET; its Origin is the page's origin, or `null` when the
//! policy sends no Referer to that target (`no-referrer`; `same-origin` to another site). A POST into a new
//! tab (`target=_blank`) is the same. Before, every POST sent the page's full URL and its origin.
//!
//! The pages are the probe's: `<meta name=referrer content=POLICY>` and one form, aimed at this origin
//! (127.0.0.1), another site (localhost, same port) or a new tab. The server answers each submission with
//! what it saw.
//!
//! A redirect hop applies the policy again to its own URL (R2 on #1974; the probe's `redirect` cases): a
//! `same-origin` page POSTing to its own endpoint, which answers 307 or 302 to another site, sends no Referer
//! on that hop; `unsafe-url` keeps the full URL; the default sends the origin. A form's `rel=noreferrer` changes
//! nothing in Chrome 148 (`relnoref-post-same`). A blob: page's POST has its real Origin (`blob-post-same`).
//!
//! Runs in the engine headless lib suite (gate stage 1).

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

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
                let text = String::from_utf8_lossy(&head).to_string();
                let header = |name: &str| {
                    text.lines()
                        .skip(1)
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(n, _)| n.trim().eq_ignore_ascii_case(name))
                        })
                        .map(|(_, v)| v.trim().to_string())
                };
                // The rest of a POST's body, so the client is not cut off mid-send.
                let end = head
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map_or(0, |p| p + 4);
                let length: usize = header("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let mut have = head.len() - end;
                while have < length {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => have += n,
                    }
                }
                let method = text.split_whitespace().next().unwrap_or("").to_string();
                let target = text.split_whitespace().nth(1).unwrap_or("/").to_string();
                // `/redir/<code>/<rest>`: <code> to the same path under /r/ on the other site (localhost).
                if let Some((code, rest)) = target
                    .strip_prefix("/redir/")
                    .and_then(|t| t.split_once('/'))
                {
                    let reply = format!(
                        "HTTP/1.1 {code} Moved\r\nlocation: http://localhost:{port}/r/{rest}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(reply.as_bytes());
                    return;
                }
                let body = match target.split_once('?') {
                    Some(("/page", query)) => {
                        let arg = |k: &str| {
                            query
                                .split('&')
                                .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
                                .unwrap_or("")
                                .to_string()
                        };
                        let (policy, to) = (arg("p"), arg("t"));
                        let meta = if policy.is_empty() {
                            String::new()
                        } else {
                            format!("<meta name=referrer content={policy}>")
                        };
                        let host = if to == "cross" {
                            format!("http://localhost:{port}")
                        } else {
                            String::new()
                        };
                        let aim = match to.as_str() {
                            "blank" => " target=_blank",
                            "relnoref" => " rel=noreferrer",
                            _ => "",
                        };
                        // `redir307` / `redir302`: the page's own endpoint, which redirects to the other site.
                        let action = match to.strip_prefix("redir") {
                            Some(code) => format!("/redir/{code}/{to}"),
                            None => format!("{host}/r/{to}"),
                        };
                        format!(
                            r#"<!doctype html>{meta}<body style="margin:0"><form{aim} method=post action="{action}"><input type=hidden name=q value=1><button style="display:block;width:400px;height:300px">go</button></form>"#
                        )
                    }
                    _ => format!(
                        "<!doctype html><pre id=r>{method} ref={} origin={}</pre>",
                        header("referer").unwrap_or_else(|| "-".into()),
                        header("origin").unwrap_or_else(|| "-".into())
                    ),
                };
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

/// Load the page with `policy` (empty: none) and its form aimed `to` (`same`, `cross`, `blank`), submit it with
/// a user's click, load what the click asked for as the app does, and return what the server saw, with the page.
fn submit(policy: &str, to: &str) -> (String, Url) {
    let port = serve();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let page = Url::parse(&format!("http://127.0.0.1:{port}/page?p={policy}&t={to}")).unwrap();
    rt.block_on(engine.load_url(view, page.clone()))
        .expect("loads");
    engine.mouse_down_at_point(view, 50.0, 50.0);
    let clicked = engine.click_at_point(view, 50.0, 50.0).navigate;
    let next = if to == "blank" {
        // The app opens the new tab's request: a POST is armed on the view that loads it.
        let open = engine
            .take_open_requests(view)
            .pop()
            .expect("a new tab was asked for");
        let post = open.post.expect("the new tab's request is a POST");
        assert!(engine.arm_open_post(view, &open.url, post));
        open.url
    } else {
        clicked.expect("the click submitted the form")
    };
    rt.block_on(engine.load_url(view, Url::parse(&next).unwrap()))
        .expect("the submission loads");
    let got = engine
        .execute_script(
            view,
            "document.getElementById('r') ? document.getElementById('r').textContent : 'NO ECHO'",
        )
        .unwrap();
    (
        got.trim_start_matches("String(\"")
            .trim_end_matches("\")")
            .to_string(),
        page,
    )
}

fn origin_of(page: &Url) -> String {
    page.origin().ascii_serialization()
}

#[test]
fn a_no_referrer_page_posts_with_no_referer_and_a_null_origin() {
    for to in ["same", "cross", "blank"] {
        assert_eq!(
            submit("no-referrer", to).0,
            "POST ref=- origin=null",
            "{to}"
        );
    }
}

#[test]
fn a_same_origin_page_posts_its_url_to_itself_and_nothing_to_another_site() {
    let (got, page) = submit("same-origin", "same");
    assert_eq!(got, format!("POST ref={page} origin={}", origin_of(&page)));
    assert_eq!(submit("same-origin", "cross").0, "POST ref=- origin=null");
}

#[test]
fn origin_policies_post_the_pages_origin_only() {
    for (policy, to) in [
        ("origin", "same"),
        ("origin", "cross"),
        ("origin", "blank"),
        ("strict-origin", "same"),
    ] {
        let (got, page) = submit(policy, to);
        assert_eq!(
            got,
            format!("POST ref={}/ origin={}", origin_of(&page), origin_of(&page)),
            "{policy} {to}"
        );
    }
}

#[test]
fn the_default_policy_posts_the_url_to_itself_and_the_origin_to_another_site() {
    let (got, page) = submit("", "same");
    assert_eq!(got, format!("POST ref={page} origin={}", origin_of(&page)));
    let (got, page) = submit("", "cross");
    assert_eq!(
        got,
        format!("POST ref={}/ origin={}", origin_of(&page), origin_of(&page))
    );
}

#[test]
fn a_redirect_hop_applies_the_pages_policy_to_its_own_url() {
    // same-origin: its own endpoint, then another site: no Referer on that hop (307 keeps the POST, 302 makes a GET).
    assert_eq!(
        submit("same-origin", "redir307").0,
        "POST ref=- origin=null"
    );
    assert_eq!(submit("same-origin", "redir302").0, "GET ref=- origin=-");
    // unsafe-url keeps the full URL across the hop; the default policy sends the origin.
    let (got, page) = submit("unsafe-url", "redir307");
    assert_eq!(got, format!("POST ref={page} origin=null"));
    let (got, page) = submit("", "redir307");
    assert_eq!(got, format!("POST ref={}/ origin=null", origin_of(&page)));
}

#[test]
fn a_forms_noreferrer_rel_changes_nothing_as_in_chrome_148() {
    let (got, page) = submit("", "relnoref");
    assert_eq!(got, format!("POST ref={page} origin={}", origin_of(&page)));
}

/// A POST's Origin (Fetch "append a request Origin header"): the policy decides, not whether a Referer can be
/// computed. A blob: page has its real origin, though it sends no Referer (Chrome 148, `blob-post-same`).
#[test]
fn a_posts_origin_follows_the_policy_and_a_blob_page_keeps_its_origin() {
    let page = Url::parse("http://127.0.0.1:8000/page").unwrap();
    let blob =
        Url::parse("blob:http://127.0.0.1:8000/7d4f0c39-1a2b-4c3d-9e8f-001122334455").unwrap();
    let same = Url::parse("http://127.0.0.1:8000/r").unwrap();
    let other = Url::parse("http://localhost:8000/r").unwrap();
    let up = Url::parse("https://127.0.0.1/r").unwrap();
    let secure = Url::parse("https://a.test/page").unwrap();
    let o = "http://127.0.0.1:8000";
    assert_eq!(post_origin(ReferrerPolicy::default(), &blob, &same), o);
    assert_eq!(
        post_origin(ReferrerPolicy::NoReferrer, &page, &same),
        "null"
    );
    assert_eq!(post_origin(ReferrerPolicy::SameOrigin, &page, &same), o);
    assert_eq!(
        post_origin(ReferrerPolicy::SameOrigin, &page, &other),
        "null"
    );
    assert_eq!(post_origin(ReferrerPolicy::Origin, &page, &other), o);
    assert_eq!(post_origin(ReferrerPolicy::StrictOrigin, &page, &up), o);
    assert_eq!(
        post_origin(ReferrerPolicy::StrictOrigin, &secure, &same),
        "null"
    );
    assert_eq!(
        post_origin(ReferrerPolicy::UnsafeUrl, &secure, &same),
        "https://a.test"
    );
}
