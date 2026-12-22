use super::*;
use std::io::{Read, Write};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="red"/></svg>"#;

/// linkedin's hero is `<img src="https://static.licdn.com/aero-v1/sc/h/<hash>">`
/// served as `image/svg+xml`: no `.svg` extension, so it went to the
/// raster lane and failed as "Unknown image format".
#[test]
fn an_extensionless_img_is_routed_to_the_svg_lane_by_its_content_type() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let (ctype, body) = match path.as_str() {
                "/page" => (
                    "text/html",
                    r#"<html><body><img src="/h/typed"><img src="/h/untyped"></body></html>"#,
                ),
                "/h/typed" => ("image/svg+xml; charset=utf-8", SVG),
                // Chrome doesn't sniff SVG: served as octet-stream it's a broken image.
                "/h/untyped" => ("application/octet-stream", SVG),
                _ => ("text/plain", ""),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        engine
            .load_url(view, Url::parse(&format!("http://127.0.0.1:{port}/page")).unwrap())
            .await
            .expect("load_url");
        engine.load_subresources(view).await.expect("subresources");
    });
    let typed = format!("http://127.0.0.1:{port}/h/typed");
    let untyped = format!("http://127.0.0.1:{port}/h/untyped");
    let svg_cache = engine.lctx.svg_cache.borrow();
    let doc = svg_cache.get(&typed).expect("image/svg+xml img must land in the SVG cache");
    assert_eq!(doc.get_size(0.0, 0.0), (40.0, 20.0));
    assert!(!engine.lctx.svg_cache.borrow().contains_key(&untyped), "SVG is never sniffed from bytes");
}
