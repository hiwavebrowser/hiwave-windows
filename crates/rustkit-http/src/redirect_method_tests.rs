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
