//! POST-NAVIGATION: how a redirect answers a POST (Fetch "HTTP-redirect fetch", step 12). A form
//! POST that lands on a 301, 302 or 303 is replayed as a GET with no body; a 307 or 308 replays the
//! same POST with the same body. The expected requests are Chrome for Testing 148.0.7778.216's:
//! a form submitted from a page on the same origin, two hops, a local server recording what
//! arrived (2026-12-09; the server and the captured output are in the PR).
//!
//! Runs in rustkit-http's lib tests (`cargo test -p rustkit-http --lib`).

use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One request as the server saw it.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    line: String,
    headers: BTreeMap<String, String>,
    body: String,
}

/// A server that answers `/redir?code=N` with status N and `Location: <to>/after` (`to` is
/// another server's origin, or empty for the same one), and everything else with 200. Returns the
/// port and every request it saw, in order.
async fn serve(to: String) -> (u16, Arc<Mutex<Vec<Seen>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let log = log.clone();
            let to = to.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let end = loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                let mut lines = head.lines();
                let line = lines.next().unwrap_or("").to_string();
                let headers: BTreeMap<String, String> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                    .collect();
                let want: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                while buf.len() < end + want {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = String::from_utf8_lossy(&buf[end..]).to_string();
                let target = line.split(' ').nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(Seen { line, headers, body });
                let reply = match target.split_once("code=").and_then(|(_, c)| c.parse::<u16>().ok()) {
                    Some(code) => format!(
                        "HTTP/1.1 {code} Moved\r\nLocation: {to}/after\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                    None => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string(),
                };
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

const BODY: &str = "a=x+y&b=%C3%A9%26%3D%3B&h=&t=l1%0D%0Al2&c=on&go=Go";

/// POST `BODY` to `/redir?code=N` the way a form submission does (Content-Type, Origin, Referer
/// from the submitting page) and return the server's two requests.
async fn post_through(code: u16) -> Vec<Seen> {
    let (_, seen) = post_across(code, false).await;
    seen
}

/// As `post_through`; with `cross` the redirect goes to a second server (another origin), whose
/// requests come back second.
async fn post_across(code: u16, cross: bool) -> ((u16, u16), Vec<Seen>) {
    let (other_port, other_seen) = serve(String::new()).await;
    let to = if cross { format!("http://127.0.0.1:{other_port}") } else { String::new() };
    let (port, seen) = serve(to).await;
    let origin = format!("http://127.0.0.1:{port}");
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/x-www-form-urlencoded"));
    headers.insert("origin", HeaderValue::from_str(&origin).unwrap());
    headers.insert("referer", HeaderValue::from_str(&format!("{origin}/p/{code}")).unwrap());
    let client = Client::new().unwrap();
    let response = timeout(
        Duration::from_secs(5),
        client.request(Method::POST, &format!("{origin}/redir?code={code}"), headers, Some(Bytes::from(BODY))),
    )
    .await
    .expect("request hung")
    .expect("request failed");
    assert_eq!(response.status.as_u16(), 200, "the redirect was not followed to /after");
    let mut out = seen.lock().unwrap().clone();
    if cross {
        out.extend(other_seen.lock().unwrap().clone());
    }
    ((port, other_port), out)
}

/// What a 301, 302 or 303 after a POST asks for next: a plain GET (Chrome 148): no body, no
/// Content-Type or Content-Length, no Origin; the Referer stays.
fn assert_became_get(code: u16, hops: &[Seen]) {
    assert_eq!(hops.len(), 2, "{code}: expected the POST and one follow-up, got {hops:?}");
    assert!(hops[0].line.starts_with("POST /redir"), "{code}: first hop {:?}", hops[0].line);
    assert_eq!(hops[0].body, BODY, "{code}: the first hop lost its body");
    let next = &hops[1];
    assert_eq!(next.line, "GET /after HTTP/1.1", "{code}: the follow-up was {:?}", next.line);
    assert_eq!(next.body, "", "{code}: the follow-up kept a body");
    for gone in ["content-type", "content-length", "origin"] {
        assert!(!next.headers.contains_key(gone), "{code}: the follow-up kept {gone}: {:?}", next.headers.get(gone));
    }
    assert!(next.headers.get("referer").is_some_and(|r| r.ends_with(&format!("/p/{code}"))), "{code}: Referer {:?}", next.headers.get("referer"));
}

/// What a 307 or 308 after a POST asks for next: the same POST (Chrome 148).
fn assert_stayed_post(code: u16, hops: &[Seen]) {
    assert_eq!(hops.len(), 2, "{code}: expected the POST and one follow-up, got {hops:?}");
    let next = &hops[1];
    assert_eq!(next.line, "POST /after HTTP/1.1", "{code}: the follow-up was {:?}", next.line);
    assert_eq!(next.body, BODY, "{code}: the follow-up lost its body");
    assert_eq!(next.headers.get("content-type").map(String::as_str), Some("application/x-www-form-urlencoded"), "{code}");
    assert_eq!(next.headers.get("content-length").map(String::as_str), Some(&*BODY.len().to_string()), "{code}");
    assert_eq!(next.headers.get("origin"), hops[0].headers.get("origin"), "{code}: Origin");
    assert!(next.headers.get("referer").is_some_and(|r| r.ends_with(&format!("/p/{code}"))), "{code}: Referer {:?}", next.headers.get("referer"));
}

#[tokio::test]
async fn post_after_301_is_replayed_as_get() {
    assert_became_get(301, &post_through(301).await);
}

#[tokio::test]
async fn post_after_302_is_replayed_as_get() {
    assert_became_get(302, &post_through(302).await);
}

#[tokio::test]
async fn post_after_303_is_replayed_as_get() {
    assert_became_get(303, &post_through(303).await);
}

#[tokio::test]
async fn post_after_307_keeps_method_and_body() {
    assert_stayed_post(307, &post_through(307).await);
}

#[tokio::test]
async fn post_after_308_keeps_method_and_body() {
    assert_stayed_post(308, &post_through(308).await);
}

/// Across origins (Chrome 148, a form on one local port redirected to another): a 307 keeps the
/// POST, body and Content-Type but the Origin becomes `null` and the Referer shrinks to the
/// origin alone; a 301 becomes a GET with that Referer and no Origin.
#[tokio::test]
async fn post_after_307_to_another_origin_sends_origin_null_and_a_trimmed_referer() {
    let ((port, _), hops) = post_across(307, true).await;
    assert_eq!(hops.len(), 2, "{hops:?}");
    let next = &hops[1];
    assert_eq!(next.line, "POST /after HTTP/1.1");
    assert_eq!(next.body, BODY);
    assert_eq!(next.headers.get("content-type").map(String::as_str), Some("application/x-www-form-urlencoded"));
    assert_eq!(next.headers.get("origin").map(String::as_str), Some("null"));
    assert_eq!(next.headers.get("referer"), Some(&format!("http://127.0.0.1:{port}/")), "the Referer is the origin alone across origins");
}

#[tokio::test]
async fn post_after_301_to_another_origin_is_a_get_with_a_trimmed_referer() {
    let ((port, _), hops) = post_across(301, true).await;
    assert_eq!(hops.len(), 2, "{hops:?}");
    let next = &hops[1];
    assert_eq!(next.line, "GET /after HTTP/1.1");
    assert_eq!(next.body, "");
    for gone in ["content-type", "content-length", "origin"] {
        assert!(!next.headers.contains_key(gone), "kept {gone}");
    }
    assert_eq!(next.headers.get("referer"), Some(&format!("http://127.0.0.1:{port}/")));
}

/// REQUEST-DEST-HEADERS: a GET whose caller set its Fetch Metadata (a script, an image) keeps it
/// across the hop, with `Sec-Fetch-Site` recomputed for the new URL; a plain GET still carries
/// nothing, and the transport adds its navigation defaults again.
#[test]
fn a_redirected_subresource_keeps_its_fetch_metadata() {
    let mut h = HeaderMap::new();
    for (n, v) in [
        ("accept", "*/*"),
        ("sec-fetch-dest", "script"),
        ("sec-fetch-mode", "no-cors"),
        ("sec-fetch-site", "same-origin"),
        ("cookie", "a=1"),
    ] {
        h.insert(HeaderName::from_static(n), HeaderValue::from_static(v));
    }
    let from = Url::parse("https://www.example.com/a.js").unwrap();
    let to = Url::parse("https://cdn.other.test/a.js").unwrap();
    let (m, next, body) = redirect_request(&Method::GET, StatusCode::FOUND, &h, &None, &from, &to, None, false);
    assert_eq!((m, body), (Method::GET, None));
    let got: Vec<(String, String)> =
        next.iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_string())).collect();
    assert_eq!(
        got,
        vec![
            ("accept".to_string(), "*/*".to_string()),
            ("sec-fetch-dest".to_string(), "script".to_string()),
            ("sec-fetch-mode".to_string(), "no-cors".to_string()),
            ("sec-fetch-site".to_string(), "cross-site".to_string()),
        ]
    );
    // A navigation the transport defaulted: nothing carried, as before.
    let plain = HeaderMap::new();
    assert!(redirect_request(&Method::GET, StatusCode::FOUND, &plain, &None, &from, &to, None, false).1.is_empty());
    // The navigation defaults stay off once the caller owns the metadata.
    assert_eq!(header_default("sec-fetch-user", Some("?1"), &next), None);
    assert_eq!(header_default("upgrade-insecure-requests", Some("1"), &next), None);
    assert_eq!(header_default("sec-fetch-user", Some("?1"), &plain), Some("?1"));
}

/// R2 on #1936: every redirect recomputes `Sec-Fetch-Site`, not only a GET's. A same-origin POST that a
/// 307 (kept a POST) or a 303 (turned into a GET) sends to another site arrives `cross-site`, the least
/// trusted relation over the chain (Fetch Metadata, "set the Sec-Fetch-Site header").
#[test]
fn a_redirected_post_recomputes_sec_fetch_site() {
    let mut h = HeaderMap::new();
    for (n, v) in [("sec-fetch-dest", "empty"), ("sec-fetch-mode", "cors"), ("sec-fetch-site", "same-origin")] {
        h.insert(HeaderName::from_static(n), HeaderValue::from_static(v));
    }
    let body = Some(Bytes::from_static(b"a=1"));
    let from = Url::parse("https://www.example.com/form").unwrap();
    let cross = Url::parse("https://tracker.test/collect").unwrap();
    let sibling = Url::parse("https://api.example.com/collect").unwrap();
    for status in [StatusCode::TEMPORARY_REDIRECT, StatusCode::PERMANENT_REDIRECT, StatusCode::SEE_OTHER, StatusCode::FOUND] {
        let (_, next, _) = redirect_request(&Method::POST, status, &h, &body, &from, &cross, None, false);
        assert_eq!(next.get("sec-fetch-site").unwrap(), "cross-site", "{status}");
        let (_, next, _) = redirect_request(&Method::POST, status, &h, &body, &from, &sibling, None, false);
        assert_eq!(next.get("sec-fetch-site").unwrap(), "same-site", "{status}");
        // The other metadata rides along unchanged.
        assert_eq!(next.get("sec-fetch-mode").unwrap(), "cors", "{status}");
    }
}

/// A request's referrer policy, given as a [`RefererRule`], decides each hop's Referer: a `same-origin`-like rule
/// sends none to another origin, and a keep-it-all rule keeps the full URL where the default would shrink it
/// (POST-FORM-REFERRER; Chrome 148, docs/diagnostics/2026-12-16/post-form-referrer/chrome-148-post-referrer.json).
#[test]
fn a_redirect_hop_takes_its_referer_from_the_rule() {
    let mut h = HeaderMap::new();
    h.insert(http::header::REFERER, HeaderValue::from_static("http://a.test/page?x=1"));
    let body = Some(Bytes::from_static(b"a=1"));
    let from = Url::parse("http://a.test/submit").unwrap();
    let cross = Url::parse("http://b.test/landing").unwrap();
    let page = Url::parse("http://a.test/page?x=1").unwrap();
    let same_only: RefererRule = Arc::new(move |to: &Url| (page.origin() == to.origin()).then(|| page.to_string()));
    let keep: RefererRule = Arc::new(|_: &Url| Some("http://a.test/page?x=1".to_string()));
    for status in [StatusCode::TEMPORARY_REDIRECT, StatusCode::FOUND] {
        let (_, next, _) = redirect_request(&Method::POST, status, &h, &body, &from, &cross, Some(&same_only), false);
        assert!(next.get("referer").is_none(), "{status}");
        let (_, next, _) = redirect_request(&Method::POST, status, &h, &body, &from, &cross, Some(&keep), false);
        assert_eq!(next.get("referer").unwrap(), "http://a.test/page?x=1", "{status}");
        // With no rule, the default: the origin alone across origins.
        let (_, next, _) = redirect_request(&Method::POST, status, &h, &body, &from, &cross, None, false);
        assert_eq!(next.get("referer").unwrap(), "http://a.test/", "{status}");
    }
}

/// #1974 (redirect hop) and the HOLD on #1967: a followed GET that carries an `Origin` (a cors request) keeps
/// it, until a redirect taints it (Fetch "HTTP-redirect fetch": the hop leaves the current URL's origin while
/// the request's origin is not that current origin), from then on `null`. Chrome 148,
/// docs/diagnostics/2026-12-16/post-form-referrer/chrome-148-redirect-hop.json: a page on a.test loads
/// `<script crossorigin>` from b.test; b.test to b.test keeps `http://a.test`, a.test to b.test keeps it, b.test
/// to c.test and b.test to a.test send `null`, and the script runs in every case.
#[test]
fn a_followed_cors_get_keeps_its_origin_until_a_redirect_taints_it() {
    let hop = |origin: &str, from: &str, to: &str| {
        let mut h = HeaderMap::new();
        for (n, v) in [("sec-fetch-dest", "script"), ("sec-fetch-mode", "cors"), ("sec-fetch-site", "cross-site")] {
            h.insert(HeaderName::from_static(n), HeaderValue::from_static(v));
        }
        h.insert(http::header::ORIGIN, HeaderValue::from_str(origin).unwrap());
        let (from, to) = (Url::parse(from).unwrap(), Url::parse(to).unwrap());
        let (_, next, _) = redirect_request(&Method::GET, StatusCode::FOUND, &h, &None, &from, &to, None, false);
        next.get("origin").map(|v| v.to_str().unwrap().to_string())
    };
    let some = |v: &str| Some(v.to_string());
    assert_eq!(hop("http://a.test", "http://b.test/s.js", "http://b.test/t.js"), some("http://a.test"));
    assert_eq!(hop("http://a.test", "http://a.test/s.js", "http://b.test/s.js"), some("http://a.test"));
    assert_eq!(hop("http://a.test", "http://b.test/s.js", "http://c.test/s.js"), some("null"));
    assert_eq!(hop("http://a.test", "http://b.test/s.js", "http://a.test/s.js"), some("null"));
    assert_eq!(hop("null", "http://c.test/s.js", "http://c.test/t.js"), some("null"));
    // A GET without an Origin (a no-cors script, a navigation) gains none.
    let from = Url::parse("http://b.test/s.js").unwrap();
    let to = Url::parse("http://c.test/s.js").unwrap();
    assert!(redirect_request(&Method::GET, StatusCode::FOUND, &HeaderMap::new(), &None, &from, &to, None, false).1.get("origin").is_none());
}

/// #1974 (redirect hop): a followed GET takes each hop's Referer from the rule, the request's policy applied to
/// the hop's URL; before, a GET hop sent none. Chrome 148 (chrome-148-redirect-hop.json): `img-default-b-to-c`
/// sends the page's origin on both hops, `img-unsafe-b-to-c` the full URL, `img-noref-a-to-a` none.
#[test]
fn a_followed_get_takes_its_referer_from_the_rule() {
    let from = Url::parse("http://b.test/i.png").unwrap();
    let to = Url::parse("http://c.test/i.png").unwrap();
    let origin_only: RefererRule = Arc::new(|_: &Url| Some("http://a.test/".to_string()));
    let none: RefererRule = Arc::new(|_: &Url| None);
    let (_, next, _) = redirect_request(&Method::GET, StatusCode::FOUND, &HeaderMap::new(), &None, &from, &to, Some(&origin_only), false);
    assert_eq!(next.get("referer").unwrap(), "http://a.test/");
    let (_, next, _) = redirect_request(&Method::GET, StatusCode::FOUND, &HeaderMap::new(), &None, &from, &to, Some(&none), false);
    assert!(next.get("referer").is_none());
}

/// #1998 R2: a cors POST to another origin, redirected there by a 301, 302 or 303, is a GET that keeps the
/// page's Origin; the same POST from a page on that origin sends none on the GET. Chrome 148,
/// docs/diagnostics/2026-12-16/replay-redirect-method/chrome-148-redirect-method.json (`cross-*`, `same-*`).
#[test]
fn a_cors_post_redirected_to_a_get_keeps_an_origin_other_than_its_own() {
    use http::header::{CONTENT_TYPE, ORIGIN};
    let from = Url::parse("http://b.test/post").unwrap();
    let to = Url::parse("http://b.test/landed").unwrap();
    let body = Some(Bytes::from_static(b"a=1"));
    for status in [StatusCode::MOVED_PERMANENTLY, StatusCode::FOUND, StatusCode::SEE_OTHER] {
        for (page, want) in [("http://a.test", Some("http://a.test")), ("http://b.test", None)] {
            let mut h = HeaderMap::new();
            h.insert(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
            h.insert(ORIGIN, HeaderValue::from_static(page));
            let (m, next, b) = redirect_request(&Method::POST, status, &h, &body, &from, &to, None, true);
            assert_eq!((m, b), (Method::GET, None), "{status}");
            assert_eq!(next.get(ORIGIN).and_then(|v| v.to_str().ok()), want, "{status} from page {page}");
            assert!(next.get(CONTENT_TYPE).is_none(), "{status}");
        }
        // Not a cors request (a form's POST navigation, a no-cors fetch): no Origin on the GET.
        let mut h = HeaderMap::new();
        h.insert(ORIGIN, HeaderValue::from_static("http://a.test"));
        let (_, next, _) = redirect_request(&Method::POST, status, &h, &body, &from, &to, None, false);
        assert!(next.get(ORIGIN).is_none(), "{status}, not cors");
    }
}
