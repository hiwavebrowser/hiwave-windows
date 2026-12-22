use super::*;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

/// Serve every request after `delay`, one thread per connection.
fn slow_font_server(delay: Duration) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                std::thread::sleep(delay);
                let body = b"not-a-real-font";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: font/ttf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            });
        }
    });
    port
}

#[test]
fn remote_web_fonts_are_fetched_concurrently() {
    // YouTube declares 135 faces; fetched one at a time they took 23s of
    // a 31s load (real-site board LOADS budget: 30s).
    const FACES: usize = 8;
    let delay = Duration::from_millis(300);
    let port = slow_font_server(delay);

    let mut css = String::new();
    for i in 0..FACES {
        css.push_str(&format!(
            "@font-face {{ font-family: f{i}; src: url(http://127.0.0.1:{port}/f{i}.ttf); }}\n"
        ));
    }
    let html = format!("<html><head><style>{css}</style></head><body>x</body></html>");

    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(view, &html).expect("load");
    // load_html leaves the page at about:blank, and the private-address
    // vet lets a page with no http(s) origin reach public addresses only:
    // every face would be denied, not fetched. Serve the page from the
    // font host, so its fetches are same-origin loopback.
    engine.views.get_mut(&view).expect("view").url =
        Some(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let started = Instant::now();
    let rules = engine.view_font_face_rules(view);
    let loaded = rt.block_on(engine.load_remote_web_fonts(view, rules));
    let elapsed = started.elapsed();

    assert_eq!(loaded, FACES, "every face should be fetched");
    assert!(
        elapsed < delay * (FACES as u32) / 2,
        "{FACES} faces at {delay:?} each took {elapsed:?}: fetched sequentially"
    );
}
