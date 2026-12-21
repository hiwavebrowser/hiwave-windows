use super::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// Serve `/page` as `html` (with `doc_headers`), anything else as a
/// stylesheet, and record each subresource request's path and Referer.
fn recording_server(html: &str, doc_headers: &'static str) -> (u16, Seen) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let html = html.replace("PORT", &port.to_string());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let referer = head
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
                .map(|(_, v)| v.trim().to_string());
            let (ctype, extra, body) = if path.starts_with("/page") {
                ("text/html", doc_headers, html.clone())
            } else {
                log.lock().unwrap().push((path, referer));
                ("text/css", "", "p{}".to_string())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (port, seen)
}

/// Load `http://127.0.0.1:<port>/page?q=1#frag` and return the Referer
/// each subresource request carried, by path.
fn referers(html: &str, doc_headers: &'static str) -> (u16, Vec<(String, Option<String>)>) {
    let (port, seen) = recording_server(html, doc_headers);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{port}/page?q=1#frag")).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        engine.load_url(view, url).await.expect("load_url");
        engine.load_subresources(view).await.expect("subresources");
    });
    let mut seen = seen.lock().unwrap().clone();
    seen.sort();
    seen.dedup();
    (port, seen)
}

const TWO_SHEETS: &str = r#"<html><head>
    <link rel="stylesheet" href="/same.css">
    <link rel="stylesheet" href="http://localhost:PORT/cross.css">
    </head><body>x</body></html>"#;

#[test]
fn subresources_carry_a_strict_origin_when_cross_origin_referer() {
    // apple's /wss/fonts answers 404 to a request with no Referer.
    let (port, seen) = referers(TWO_SHEETS, "");
    assert_eq!(
        seen,
        vec![("/same.css".to_string(), Some(format!("http://127.0.0.1:{port}/page?q=1")))],
        "same-origin: the full URL without its fragment; the cross-origin loopback `localhost` sheet is denied by the subresource vet (#445: a local page reaches only its own origin), as in fbc6268f; the cross-origin Referer values are pinned in rustkit-net security.rs"
    );
}

#[test]
fn the_documents_referrer_policy_header_is_respected() {
    let (_, seen) = referers(TWO_SHEETS, "Referrer-Policy: no-referrer\r\n");
    // One sheet: the cross-origin loopback one is denied by the vet (#445).
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen.iter().all(|(_, r)| r.is_none()), "{seen:?}");
}

#[test]
fn a_meta_referrer_overrides_the_header() {
    let html = TWO_SHEETS.replace(
        "<head>",
        r#"<head><meta name="Referrer" content="same-origin"><meta name="referrer" content="bogus">"#,
    );
    let (port, seen) = referers(&html, "Referrer-Policy: unsafe-url\r\n");
    assert_eq!(
        seen,
        vec![("/same.css".to_string(), Some(format!("http://127.0.0.1:{port}/page?q=1")))],
        "the cross-origin loopback `localhost` sheet is denied by the subresource vet (#445: a local page reaches only its own origin), as in fbc6268f; the cross-origin Referer values are pinned in rustkit-net security.rs"
    );
}
