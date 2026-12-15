//! HTTP-HEAD-BODY-READ (VK-LOAD-HANG): RFC 9112 §6.3 says a response to
//! HEAD, and any 1xx/204/304 response, ends at the blank line after its
//! headers whatever Content-Length or Transfer-Encoding says. The servers
//! here answer and then HOLD the connection open (keep-alive), so a client
//! that tries to read a body waits forever; each request runs under a short
//! timeout so a hang fails the test instead of blocking the suite.

use super::*;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Long enough for loopback, short enough that a hang fails fast.
const SETTLE: Duration = Duration::from_secs(3);

/// Serve `reply` to every connection, then keep the socket open (as a
/// keep-alive server does) until the peer closes it. Records each
/// request line.
async fn serve_keep_alive(reply: String) -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let reply = reply.clone();
            let seen = s2.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                seen.lock().unwrap().push(head.lines().next().unwrap_or("").to_string());
                let _ = s.write_all(reply.as_bytes()).await;
                // Hold the connection until the client hangs up.
                let _ = s.read(&mut buf).await;
            });
        }
    });
    (port, seen)
}

async fn settle(method: Method, port: u16) -> Response {
    let c = Client::new().unwrap().with_follow_redirects(false);
    timeout(SETTLE, c.request(method, &format!("http://127.0.0.1:{port}/"), HeaderMap::new(), None))
        .await
        .expect("request hung: the client read a body that does not exist")
        .expect("request failed")
}

#[tokio::test]
async fn head_with_chunked_settles() {
    let (port, _) = serve_keep_alive("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".into()).await;
    let r = settle(Method::HEAD, port).await;
    assert_eq!(r.status.as_u16(), 200);
    assert!(r.body.is_empty());
}

#[tokio::test]
async fn head_with_content_length_settles() {
    let (port, _) = serve_keep_alive("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n".into()).await;
    let r = settle(Method::HEAD, port).await;
    assert_eq!(r.status.as_u16(), 200);
    assert!(r.body.is_empty());
    // The header still describes the GET body (RFC 9110 §9.3.2).
    assert_eq!(r.header("content-length"), Some("5"));
}

#[tokio::test]
async fn head_301_with_chunked_settles() {
    // The vk adblock probe: ads.vk.com answers HEAD with 301 + chunked, no body.
    let (port, _) = serve_keep_alive(
        "HTTP/1.1 301 Moved Permanently\r\nLocation: /elsewhere\r\nTransfer-Encoding: chunked\r\n\r\n".into(),
    )
    .await;
    let r = settle(Method::HEAD, port).await;
    assert_eq!(r.status.as_u16(), 301);
    assert!(r.body.is_empty());
}

#[tokio::test]
async fn head_with_content_length_zero_settles() {
    let (port, _) = serve_keep_alive("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into()).await;
    let r = settle(Method::HEAD, port).await;
    assert_eq!(r.status.as_u16(), 200);
    assert!(r.body.is_empty());
}

#[tokio::test]
async fn head_301_with_content_length_zero_settles() {
    let (port, _) = serve_keep_alive(
        "HTTP/1.1 301 Moved Permanently\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n".into(),
    )
    .await;
    let r = settle(Method::HEAD, port).await;
    assert_eq!(r.status.as_u16(), 301);
}

#[tokio::test]
async fn get_with_chunked_still_reads_the_body() {
    let (port, _) = serve_keep_alive(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n".into(),
    )
    .await;
    let r = settle(Method::GET, port).await;
    assert_eq!(r.text().unwrap(), "hello");
}

#[tokio::test]
async fn no_content_204_with_content_length_settles() {
    let (port, _) = serve_keep_alive("HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\n".into()).await;
    let r = settle(Method::GET, port).await;
    assert_eq!(r.status.as_u16(), 204);
    assert!(r.body.is_empty());
}

#[tokio::test]
async fn no_content_204_with_chunked_settles() {
    let (port, _) = serve_keep_alive("HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n".into()).await;
    let r = settle(Method::GET, port).await;
    assert_eq!(r.status.as_u16(), 204);
}

#[tokio::test]
async fn not_modified_304_with_content_length_settles() {
    let (port, _) = serve_keep_alive("HTTP/1.1 304 Not Modified\r\nContent-Length: 1234\r\n\r\n".into()).await;
    let r = settle(Method::GET, port).await;
    assert_eq!(r.status.as_u16(), 304);
    assert!(r.body.is_empty());
}

#[tokio::test]
async fn not_modified_304_without_framing_settles() {
    // No Content-Length, no chunked: the old fallback read to EOF.
    let (port, _) = serve_keep_alive("HTTP/1.1 304 Not Modified\r\nETag: \"x\"\r\n\r\n".into()).await;
    let r = settle(Method::GET, port).await;
    assert_eq!(r.status.as_u16(), 304);
}

#[tokio::test]
async fn the_client_works_after_a_head_on_a_held_connection() {
    // The h1 client opens a connection per request (no pool yet), so
    // "reuse" here means: a HEAD that the server leaves open does not
    // wedge the client, and the next GET on the same client is whole.
    let (head_port, _) = serve_keep_alive("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n".into()).await;
    let (get_port, _) = serve_keep_alive("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".into()).await;
    let c = Client::new().unwrap();
    let head = timeout(SETTLE, c.request(Method::HEAD, &format!("http://127.0.0.1:{head_port}/"), HeaderMap::new(), None))
        .await
        .expect("HEAD hung")
        .unwrap();
    assert!(head.body.is_empty());
    let get = timeout(SETTLE, c.get(&format!("http://127.0.0.1:{get_port}/")))
        .await
        .expect("GET after HEAD hung")
        .unwrap();
    assert_eq!(get.text().unwrap(), "hello");
}

#[tokio::test]
async fn a_followed_redirect_keeps_head() {
    // Chrome keeps HEAD across 301/302/303; replaying it as GET would
    // download the whole target for a probe that wanted headers only.
    let (target, target_seen) = serve_keep_alive("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n".into()).await;
    let (port, _) = serve_keep_alive(format!(
        "HTTP/1.1 301 Moved Permanently\r\nLocation: http://127.0.0.1:{target}/t\r\nContent-Length: 0\r\n\r\n"
    ))
    .await;
    let c = Client::new().unwrap();
    let r = timeout(SETTLE, c.request(Method::HEAD, &format!("http://127.0.0.1:{port}/"), HeaderMap::new(), None))
        .await
        .expect("redirected HEAD hung")
        .unwrap();
    assert_eq!(r.status.as_u16(), 200);
    assert!(r.body.is_empty());
    assert_eq!(target_seen.lock().unwrap().as_slice(), ["HEAD /t HTTP/1.1"]);
}

#[tokio::test]
async fn an_early_hints_103_is_skipped_for_the_final_response() {
    // Interim 1xx responses precede the real one on the same connection
    // (RFC 9110 §15.2); the client must read on to the final status.
    let (port, _) = serve_keep_alive(
        "HTTP/1.1 103 Early Hints\r\nLink: </style.css>; rel=preload; as=style\r\n\r\n\
         HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"
            .into(),
    )
    .await;
    let r = settle(Method::GET, port).await;
    assert_eq!(r.status.as_u16(), 200);
    assert_eq!(r.text().unwrap(), "hello");
}

#[tokio::test]
async fn a_100_continue_is_skipped_for_the_final_response() {
    let (port, _) = serve_keep_alive(
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".into(),
    )
    .await;
    let r = settle(Method::GET, port).await;
    assert_eq!(r.status.as_u16(), 200);
    assert_eq!(r.text().unwrap(), "hello");
}

#[tokio::test]
async fn a_head_after_interim_responses_settles_on_the_final_status() {
    let (port, _) = serve_keep_alive(
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a.js>; rel=preload\r\n\r\n\
         HTTP/1.1 301 Moved Permanently\r\nLocation: /x\r\nTransfer-Encoding: chunked\r\n\r\n"
            .into(),
    )
    .await;
    let r = settle(Method::HEAD, port).await;
    assert_eq!(r.status.as_u16(), 301);
    assert!(r.body.is_empty());
    assert!(r.header("link").is_none(), "an interim response's headers leaked into the final one");
}
