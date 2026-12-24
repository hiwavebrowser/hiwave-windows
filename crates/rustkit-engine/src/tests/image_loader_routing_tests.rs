use super::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

// 4x4 RGBA, every texel opaque red.
const RED_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04,
    0x08, 0x06, 0x00, 0x00, 0x00, 0xa9, 0xf1, 0x9e, 0x7e, 0x00, 0x00, 0x00,
    0x15, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0xf0,
    0x9f, 0x01, 0x09, 0x30, 0x31, 0xa0, 0x01, 0xc2, 0x02, 0x00, 0x83, 0xd1,
    0x02, 0x06, 0xb3, 0x4b, 0xd2, 0x9b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

const PAGE: &str = r#"<html><body>
    <img src="/same.png"><img src="/same.png">
    <img src="http://localhost:PORT/cross.png">
    <img src="/tracker.png">
    </body></html>"#;

type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// Serve `/page` as [`PAGE`], anything else as a PNG, and record each
/// image request's path and Referer.
fn recording_server() -> (u16, Seen) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let html = PAGE.replace("PORT", &port.to_string());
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
            let (ctype, body): (&str, &[u8]) = if path.starts_with("/page") {
                ("text/html", html.as_bytes())
            } else {
                log.lock().unwrap().push((path, referer));
                ("image/png", RED_PNG)
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
        }
    });
    (port, seen)
}

/// An `<img>` went out through the image manager's own HTTP client: no
/// Referer (hotlink-protected CDNs refuse that), and past the request
/// interceptor, so a blocked tracker pixel was fetched anyway.
#[test]
fn an_img_is_fetched_through_the_loader_with_its_referer_and_the_shield() {
    let (port, seen) = recording_server();
    let mut shield = rustkit_net::RequestInterceptor::new();
    shield.block(rustkit_net::intercept::UrlPattern::contains("tracker"));
    let mut engine =
        Engine::with_interceptor(EngineConfig::default(), Some(shield)).expect("engine");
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
    assert_eq!(
        seen,
        vec![("/same.png".to_string(), Some(format!("http://127.0.0.1:{port}/page?q=1")))],
        "one request per image the shield allows, with the policy's Referer; none for the blocked one, \
         and none for the cross-origin loopback `localhost` image, which the subresource vet denies \
         (#445, as in fbc6268f; the origin-only Referer is pinned in rustkit-net security.rs)"
    );

    let at = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
    assert_eq!(engine.get_image_dimensions(&at("/same.png")), Some((4, 4)));
    assert!(!engine.is_image_cached(&at("/tracker.png")));
}

/// The image manager makes no request of its own: there is no second
/// way out for an image URL.
#[test]
fn the_image_manager_does_not_fetch() {
    let (port, seen) = recording_server();
    let url = Url::parse(&format!("http://127.0.0.1:{port}/direct.png")).unwrap();
    let manager = ImageManager::new();
    assert!(manager.load_blocking(url.clone()).is_err());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert!(rt.block_on(manager.load(url)).is_err());
    assert!(seen.lock().unwrap().is_empty(), "{:?}", seen.lock().unwrap());
}
