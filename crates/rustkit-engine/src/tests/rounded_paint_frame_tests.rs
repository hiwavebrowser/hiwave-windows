use super::*;
use std::io::{Read, Write};

// 4x4 RGBA, every texel (0, 0, 0, 0).
const CLEAR_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04,
    0x08, 0x06, 0x00, 0x00, 0x00, 0xa9, 0xf1, 0x9e, 0x7e, 0x00, 0x00, 0x00,
    0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x60, 0xa0, 0x1c, 0x00,
    0x00, 0x00, 0x44, 0x00, 0x01, 0xe9, 0x1e, 0x9b, 0x51, 0x00, 0x00, 0x00,
    0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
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

// Three 60x60 boxes down the left edge, 40px apart from y=20:
// a transparent image over blue, a red image in a circular clip, and a
// circular box with a 10px green spread shadow.
const PAGE: &str = r#"<!DOCTYPE html><html><head><style>
body { margin: 20px; background: white; }
div { width: 60px; height: 60px; margin: 0 0 40px 20px; }
img { display: block; width: 60px; height: 60px; }
#over { background: #0000ff; }
#clip { border-radius: 50%; overflow: hidden; }
#shadow { border-radius: 50%; background: white; box-shadow: 0 0 0 10px #00ff00; }
</style></head><body>
<div id="over"><img src="/clear.png"></div>
<div id="clip"><img src="/red.png"></div>
<div id="shadow"></div>
</body></html>"#;

fn serve() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let (ctype, body): (&str, &[u8]) =
                match head.split_whitespace().nth(1).unwrap_or("") {
                    "/" => ("text/html", PAGE.as_bytes()),
                    "/clear.png" => ("image/png", CLEAR_PNG),
                    "/red.png" => ("image/png", RED_PNG),
                    _ => ("text/plain", b""),
                };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
        }
    });
    port
}

/// The pixel at `(x, y)` of a binary PPM.
fn pixel(ppm: &[u8], x: usize, y: usize) -> [u8; 3] {
    let mut fields = Vec::new();
    let mut pos = 0;
    while fields.len() < 4 {
        let start = pos;
        while !ppm[pos].is_ascii_whitespace() {
            pos += 1;
        }
        fields.push(std::str::from_utf8(&ppm[start..pos]).unwrap());
        pos += 1;
    }
    assert_eq!(fields[0], "P6");
    let width: usize = fields[1].parse().unwrap();
    let p = &ppm[pos + (y * width + x) * 3..][..3];
    [p[0], p[1], p[2]]
}

#[test]
fn image_alpha_rounded_image_clips_and_rounded_shadows_reach_the_frame() {
    let port = serve();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 200,
            height: 340,
        })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(
        view,
        Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
    ))
    .expect("load_url");
    engine.render_view(view).expect("render");
    let path = std::env::temp_dir().join(format!("rustkit-rounded-paint-{port}.ppm"));
    engine
        .capture_frame(view, path.to_str().unwrap())
        .expect("capture");
    let ppm = std::fs::read(&path).expect("frame");
    let _ = std::fs::remove_file(&path);

    const WHITE: [u8; 3] = [255, 255, 255];
    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];

    // A fully transparent image shows the blue behind it. Drawn without
    // blending it painted its own texels: black.
    assert_eq!(pixel(&ppm, 70, 50), [0, 0, 255], "transparent image over blue");

    // The red image fills the circle and is cut at its corners.
    assert_eq!(pixel(&ppm, 70, 150), RED, "centre of the clipped image");
    assert_eq!(pixel(&ppm, 42, 122), WHITE, "top-left corner of the clipped image");
    assert_eq!(pixel(&ppm, 97, 177), WHITE, "bottom-right corner of the clipped image");

    // The ring is green on its axis and round at the corner of its
    // bounding square; the box inside it stays white.
    assert_eq!(pixel(&ppm, 70, 215), GREEN, "top of the ring");
    assert_eq!(pixel(&ppm, 32, 212), WHITE, "corner of the ring's bounding square");
    assert_eq!(pixel(&ppm, 70, 250), WHITE, "inside the shadowed box");
}
