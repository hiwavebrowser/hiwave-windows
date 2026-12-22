use super::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// A 2x2 red PNG.
const DOT_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
    0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd,
    0xd4, 0x9a, 0x73, 0x00, 0x00, 0x00, 0x10, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x3c,
    0xc1, 0x00, 0x02, 0x4c, 0x60, 0x92, 0x01, 0x00, 0x0a, 0x52, 0x00, 0xcc, 0x82, 0xce, 0x0a,
    0x79, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

const PAGE: &str = r#"<html><head><style>
div { width: 50px; height: 20px; }
.shown { background: url(/shown.png) no-repeat; }
.again { background-image: url(/shown.png); }
.cross { background-image: url(http://localhost:PORT/cross.png); }
.blocked { background-image: url(/tracker.png); }
.hidden { display: none; background-image: url(/hidden.png); }
</style></head><body><div class="shown"></div><div class="again"></div><div class="cross"></div>
<div class="blocked"></div><div class="hidden"></div></body></html>"#;

const SVG_PAGE: &str = r#"<html><head><style>
body { margin: 0; }
div { height: 10px; }
.one { width: 40px; background: url(/green.svg) no-repeat; }
.row { width: 30px; background: url(/blue.svg) repeat-x; }
</style></head><body><div class="one"></div><div class="row"></div></body></html>"#;

/// A 10x10 square of `fill`, served as `image/svg+xml`.
fn square_svg(fill: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="{fill}"/></svg>"#
    )
}

type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// Serve `/page` as [`PAGE`], anything else as a PNG, and record each
/// image request's path and Referer.
fn recording_server() -> (u16, Seen) {
    recording_server_for(PAGE)
}

/// [`recording_server`] serving `page`; `/green.svg` and `/blue.svg`
/// are squares of that color.
fn recording_server_for(page: &'static str) -> (u16, Seen) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let html = page.replace("PORT", &port.to_string());
    let green = square_svg("#00ff00");
    let blue = square_svg("#0000ff");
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
            } else if path.ends_with(".svg") {
                log.lock().unwrap().push((path.clone(), referer));
                let svg = if path == "/green.svg" { &green } else { &blue };
                ("image/svg+xml", svg.as_bytes())
            } else {
                log.lock().unwrap().push((path, referer));
                ("image/png", DOT_PNG)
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

/// Only `<img>` was fetched: a `background: url(...)` over http never
/// left the display list, so no page's CSS image painted. It goes out as
/// an `<img>` does: through the loader, past the shield, with the
/// policy's Referer.
#[test]
fn a_css_background_image_is_fetched() {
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
        vec![
            ("/shown.png".to_string(), Some(format!("http://127.0.0.1:{port}/page?q=1"))),
        ],
        "one request per same-origin background the shield allows, with the policy's Referer; \
         none for the blocked one, none for a box that is not rendered, and none for the \
         cross-origin loopback `localhost` image: the subresource vet only lets a local page \
         reach its own origin (the origin-only Referer is pinned in security.rs)"
    );

    let at = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
    assert!(
        engine.lctx.image_manager.is_cached(&at("/shown.png")),
        "the background image is in the cache paint reads"
    );
    assert!(!engine.is_image_cached(&at("/tracker.png")));
}

/// Navigate to `page` and return the image paths the navigation
/// requested, then the paths requested once `load_subresources` has run
/// again on the finished document. The second list is the control: what
/// is in it and not in the first was there to discover and was missed.
fn requested_by_navigation_then_reload(page: &'static str) -> (Vec<String>, Vec<String>) {
    let (port, seen) = recording_server_for(page);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{port}/page")).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let paths = |seen: &Seen| -> Vec<String> {
        let mut paths: Vec<String> = seen.lock().unwrap().iter().map(|(p, _)| p.clone()).collect();
        paths.sort();
        paths.dedup();
        paths
    };
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let by_navigation = paths(&seen);
    rt.block_on(engine.load_subresources(view)).expect("subresources");
    (by_navigation, paths(&seen))
}

/// Images were discovered once, before page scripts ran: `navigate`
/// loads subresources, runs the scripts, flushes their DOM writes and
/// finishes. An `<img>` a script appended was laid out and never
/// fetched.
#[test]
fn an_img_a_script_adds_is_fetched_by_the_navigation() {
    const SCRIPTED_IMG_PAGE: &str = r#"<html><body><img src="/parsed.png"><script>
var img = document.createElement('img');
img.setAttribute('src', '/added.png');
document.body.appendChild(img);
</script></body></html>"#;
    let (by_navigation, after_reload) = requested_by_navigation_then_reload(SCRIPTED_IMG_PAGE);
    let has = |paths: &[String], path: &str| paths.iter().any(|p| p == path);
    assert!(has(&by_navigation, "/parsed.png"), "the parsed <img> is fetched: {by_navigation:?}");
    assert!(
        has(&after_reload, "/added.png"),
        "control: the script appended the <img> and a second discovery finds it: {after_reload:?}"
    );
    assert!(
        has(&by_navigation, "/added.png"),
        "the navigation itself fetches an <img> a script added: {by_navigation:?}"
    );
}

/// The same for a CSS background a script switches on by class.
#[test]
fn a_background_a_script_turns_on_is_fetched_by_the_navigation() {
    const SCRIPTED_BG_PAGE: &str = r#"<html><head><style>
div { width: 50px; height: 20px; }
.late { background: url(/late.png) no-repeat; }
</style></head><body><div id="box"></div><script>
document.getElementById('box').setAttribute('class', 'late');
</script></body></html>"#;
    let (by_navigation, after_reload) = requested_by_navigation_then_reload(SCRIPTED_BG_PAGE);
    let has = |paths: &[String], path: &str| paths.iter().any(|p| p == path);
    assert!(
        has(&after_reload, "/late.png"),
        "control: the script set the class and a second discovery finds the background: {after_reload:?}"
    );
    assert!(
        has(&by_navigation, "/late.png"),
        "the navigation itself fetches a background a script turned on: {by_navigation:?}"
    );
}

/// Serve `/page` as `page` and every other path as an image negotiated
/// the way the image CDNs do it: AVIF to a request whose `Accept` names
/// `image/avif`, PNG to any other. Records each request's path and
/// `Accept`.
fn negotiating_server(page: &'static str) -> (u16, Seen) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    // The start of an AVIF file: an `ftyp` box with the `avif` brand.
    const AVIF_HEAD: &[u8] = b"\x00\x00\x00\x1cftypavif\x00\x00\x00\x00avifmif1miaf";
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let accept = head
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("accept"))
                .map(|(_, v)| v.trim().to_string());
            let wants_avif = accept.as_deref().is_some_and(|a| a.contains("image/avif"));
            let (ctype, body): (&str, &[u8]) = if path.starts_with("/page") {
                ("text/html", page.as_bytes())
            } else if wants_avif {
                ("image/avif", AVIF_HEAD)
            } else {
                ("image/png", DOT_PNG)
            };
            log.lock().unwrap().push((path, accept));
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

/// Image requests went out with the navigation's `Accept`, which lists
/// `image/avif`. There is no AVIF decoder, and the CDNs answer that
/// header with AVIF, so 44 `<img>`s on microsoft, shopify and walmart
/// failed as "Unknown image format" (2026-10-03 census). An image
/// request now names only what the engine decodes; the navigation's
/// header keeps its browser shape.
#[test]
fn an_image_request_accepts_only_formats_the_engine_decodes() {
    const NEGOTIATED_PAGE: &str = r#"<html><head><style>
div { width: 50px; height: 20px; background: url(/bg.jpg) no-repeat; }
</style></head><body><img src="/hero.jpg"><div></div></body></html>"#;
    let (port, seen) = negotiating_server(NEGOTIATED_PAGE);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{port}/page")).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        engine.load_url(view, url).await.expect("load_url");
        engine.load_subresources(view).await.expect("subresources");
    });

    let seen = seen.lock().unwrap().clone();
    let accept_of = |path: &str| -> String {
        seen.iter()
            .find(|(p, _)| p == path)
            .unwrap_or_else(|| panic!("{path} was requested; saw {seen:?}"))
            .1
            .clone()
            .unwrap_or_default()
    };
    for path in ["/hero.jpg", "/bg.jpg"] {
        let accept = accept_of(path);
        assert!(
            !accept.contains("avif"),
            "{path} must not advertise AVIF, which nothing here decodes: {accept:?}"
        );
        assert!(
            accept.contains("image/webp") && accept.contains("image/svg+xml"),
            "{path} still names the formats that are decoded: {accept:?}"
        );
        let at = Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        assert!(
            engine.lctx.image_manager.is_cached(&at),
            "{path} decodes: the server sent a format the request asked for"
        );
    }
    assert!(
        accept_of("/page").starts_with("text/html,"),
        "the navigation keeps its document Accept"
    );
}

/// SVG backgrounds were skipped at discovery: only `<img>` commands
/// were spliced from the SVG cache, so a fetched one would never paint.
/// Each is fetched now and painted as vector commands, one copy per
/// tile the raster lane would draw, clipped to the box.
#[test]
fn a_css_svg_background_is_fetched_and_painted_per_tile() {
    let (port, seen) = recording_server_for(SVG_PAGE);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{port}/page")).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        engine.load_url(view, url).await.expect("load_url");
        engine.load_subresources(view).await.expect("subresources");
    });

    let mut paths: Vec<String> = seen.lock().unwrap().iter().map(|(p, _)| p.clone()).collect();
    paths.sort();
    assert_eq!(paths, vec!["/blue.svg".to_string(), "/green.svg".to_string()]);

    let dl = engine.views[&view].display_list.as_ref().expect("display list");
    assert!(
        !dl.commands.iter().any(|c| matches!(c,
            rustkit_layout::DisplayCommand::BackgroundImage { url, .. } if url.ends_with(".svg"))),
        "a cached SVG background is replaced by its vector commands"
    );
    let fills = |r: u8, g: u8, b: u8| -> Vec<(f32, f32, f32, f32)> {
        dl.commands
            .iter()
            .filter_map(|c| match c {
                rustkit_layout::DisplayCommand::FillRect { rect, color }
                    if (color.r, color.g, color.b) == (r, g, b) =>
                {
                    Some((rect.x, rect.y, rect.width, rect.height))
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(fills(0, 255, 0), vec![(0.0, 0.0, 10.0, 10.0)], "no-repeat paints once at the origin");
    assert_eq!(
        fills(0, 0, 255),
        vec![(0.0, 10.0, 10.0, 10.0), (10.0, 10.0, 10.0, 10.0), (20.0, 10.0, 10.0, 10.0)],
        "repeat-x paints one tile per 10px across the 30px box"
    );
}

/// A `data:image/svg+xml` image went to the raster decoder, whose
/// stand-in rasterizer draws only solid `<rect>`s: bing's logo (radial
/// gradients and paths, as a background and as an `<img>`) painted
/// nothing. It is decoded into the SVG cache at the splice instead, so
/// it paints as vector commands on the first layout, with no fetch.
#[test]
fn a_data_svg_background_and_img_paint_as_vectors() {
    let html = r#"<html><head><style>
body { margin: 0; }
div { width: 30px; height: 10px; }
.bg { background: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='%2300ff00'/%3E%3C/svg%3E") repeat-x; }
img { display: block; width: 10px; height: 10px; }
</style></head><body><div class="bg"></div>
<img src="data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIxMCIgaGVpZ2h0PSIxMCI+PHJlY3Qgd2lkdGg9IjEwIiBoZWlnaHQ9IjEwIiBmaWxsPSIjMDAwMGZmIi8+PC9zdmc+">
</body></html>"#;
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");

    let dl = engine.views[&view].display_list.as_ref().expect("display list");
    assert!(
        !dl.commands.iter().any(|c| matches!(c,
            rustkit_layout::DisplayCommand::BackgroundImage { url, .. }
            | rustkit_layout::DisplayCommand::Image { url, .. } if url.starts_with("data:image/svg+xml"))),
        "a data: SVG is replaced by its vector commands, not left for the raster upload"
    );
    let fills = |r: u8, g: u8, b: u8| -> Vec<(f32, f32, f32, f32)> {
        dl.commands
            .iter()
            .filter_map(|c| match c {
                rustkit_layout::DisplayCommand::FillRect { rect, color }
                    if (color.r, color.g, color.b) == (r, g, b) =>
                {
                    Some((rect.x, rect.y, rect.width, rect.height))
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        fills(0, 255, 0),
        vec![(0.0, 0.0, 10.0, 10.0), (10.0, 0.0, 10.0, 10.0), (20.0, 0.0, 10.0, 10.0)],
        "the url-encoded background tiles across its 30px box"
    );
    assert_eq!(fills(0, 0, 255), vec![(0.0, 10.0, 10.0, 10.0)], "the base64 <img> paints in its box");
}

/// The board's mask-image repro (docs/diagnostics/2026-10-06): a 50x50
/// red box at (8, 8) masked by a data: SVG circle. Chrome paints a red
/// circle; RustKit painted the 50x50 red square, `mask-image` being
/// unparsed. The mask is spliced as the SVG's own commands, recoloured
/// red and clipped to the box.
#[test]
fn the_mask_image_repro_paints_a_red_circle_not_a_square() {
    let html = r#"<!DOCTYPE html>
<html><body>
<div style="width: 50px; height: 50px; background-color: rgb(255, 0, 0); -webkit-mask-image: url('data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 10 10%22><circle cx=%225%22 cy=%225%22 r=%225%22/></svg>'); mask-image: url('data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 10 10%22><circle cx=%225%22 cy=%225%22 r=%225%22/></svg>');"></div>
</body></html>"#;
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");

    let dl = engine.views[&view].display_list.as_ref().expect("display list");
    let red = |c: &rustkit_css::Color| (c.r, c.g, c.b) == (255, 0, 0);
    assert!(
        !dl.commands.iter().any(|c| match c {
            rustkit_layout::DisplayCommand::SolidColor(color, _)
            | rustkit_layout::DisplayCommand::RoundedRect { color, .. } => red(color),
            _ => false,
        }),
        "the unmasked red square still paints: {:?}",
        dl.commands
    );
    assert!(
        !dl.commands.iter().any(|c| matches!(c, rustkit_layout::DisplayCommand::MaskedColor { .. })),
        "a data: SVG mask is spliced as vector commands"
    );
    let circles: Vec<(f32, f32, f32)> = dl
        .commands
        .iter()
        .filter_map(|c| match c {
            rustkit_layout::DisplayCommand::FillCircle { cx, cy, radius, color } if red(color) => {
                Some((*cx, *cy, *radius))
            }
            _ => None,
        })
        .collect();
    assert_eq!(circles, vec![(33.0, 33.0, 25.0)], "{:?}", dl.commands);
    assert!(
        dl.commands.iter().any(|c| matches!(c,
            rustkit_layout::DisplayCommand::PushClip(r)
                if (r.x, r.y, r.width, r.height) == (8.0, 8.0, 50.0, 50.0))),
        "the mask paints inside the box"
    );
}

/// `mask` is not inherited (css-masking-1 §6): a masked parent's child
/// paints its own background unmasked, not through the parent's icon.
#[test]
fn a_mask_is_not_inherited_by_a_child() {
    let html = r#"<html><head><style>
body { margin: 0; }
.p { width: 40px; height: 40px; background-color: rgb(255, 0, 0); mask-image: url(icon.svg); }
.c { width: 20px; height: 20px; background-color: rgb(0, 0, 255); }
</style></head><body><div class="p"><div class="c"></div></div></body></html>"#;
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 100, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");
    let dl = engine.views[&view].display_list.as_ref().expect("display list");
    let masked: Vec<(u8, u8, u8)> = dl
        .commands
        .iter()
        .filter_map(|c| match c {
            rustkit_layout::DisplayCommand::MaskedColor { color, .. } => Some((color.r, color.g, color.b)),
            _ => None,
        })
        .collect();
    assert_eq!(masked, vec![(255, 0, 0)], "only the parent is masked: {:?}", dl.commands);
    assert!(
        dl.commands.iter().any(|c| matches!(c,
            rustkit_layout::DisplayCommand::SolidColor(color, r)
                if (color.r, color.g, color.b) == (0, 0, 255)
                    && (r.x, r.y, r.width, r.height) == (0.0, 0.0, 20.0, 20.0))),
        "the child paints its own background unmasked: {:?}",
        dl.commands
    );
}

/// Both mask lanes reach the frame: the vector one (a data: SVG,
/// spliced as recoloured commands) and the raster one (a PNG whose
/// alpha is uploaded as a white mask texture and drawn tinted). The
/// PNG is 2x1, its left pixel opaque and its right transparent,
/// stretched over a 40x20 blue box: the left half is blue, the right
/// half shows the white page (sampled away from the seam, where the
/// texture filter blends the two). The PNG mask sits in a style sheet:
/// the inline `style` parser splits at every `;`, `;base64` included.
#[test]
fn vector_and_raster_masks_reach_the_frame() {
    let html = r#"<html><head><style>
body { margin: 0; }
.png { width: 40px; height: 20px; background-color: rgb(0, 0, 255); -webkit-mask: url(data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAD0lEQVR4nGNgYGD4D8QMAAUEAQCwBUiSAAAAAElFTkSuQmCC) 0 0 / 100% 100% no-repeat; }
</style></head><body>
<div style="width: 50px; height: 50px; background-color: rgb(255, 0, 0); mask-image: url('data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 10 10%22><circle cx=%225%22 cy=%225%22 r=%225%22/></svg>')"></div>
<div class="png"></div>
</body></html>"#;
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 100, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");
    engine.render_view(view).expect("render");
    let path = std::env::temp_dir().join(format!("rustkit-mask-frame-{}.ppm", std::process::id()));
    engine.capture_frame(view, path.to_str().unwrap()).expect("capture");
    let ppm = std::fs::read(&path).expect("frame");
    let _ = std::fs::remove_file(&path);

    // The pixel at `(x, y)` of a binary PPM.
    let pixel = |x: usize, y: usize| -> [u8; 3] {
        let mut fields = Vec::new();
        let mut pos = 0;
        while fields.len() < 4 {
            let start = pos;
            while !ppm[pos].is_ascii_whitespace() {
                pos += 1;
            }
            fields.push(std::str::from_utf8(&ppm[start..pos]).unwrap().to_string());
            pos += 1;
        }
        assert_eq!(fields[0], "P6");
        let width: usize = fields[1].parse().unwrap();
        let p = &ppm[pos + (y * width + x) * 3..][..3];
        [p[0], p[1], p[2]]
    };

    const WHITE: [u8; 3] = [255, 255, 255];
    assert_eq!(pixel(25, 25), [255, 0, 0], "inside the circle");
    assert_eq!(pixel(2, 2), WHITE, "the box's corner, outside the circle");
    assert_eq!(pixel(47, 47), WHITE, "the opposite corner");
    assert_eq!(pixel(5, 60), [0, 0, 255], "under the opaque half of the PNG mask");
    assert_eq!(pixel(35, 60), WHITE, "under the transparent half");
}

/// An SVG image with `width`/`height` and no `viewBox` scales to its
/// box, as Blink synthesizes the viewBox for SVG images; `render` drew
/// it at its own size, so moving data: SVGs onto the vector lane left
/// every 100x100 square of the images-intrinsic case at 100x100.
#[test]
fn an_svg_image_without_a_viewbox_scales_to_its_box() {
    let html = r#"<html><head><style>
body { margin: 0; }
img { display: block; }
</style></head><body>
<img style="width: 20px; height: 20px" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='%23ff0000'/%3E%3C/svg%3E">
<div style="width: 40px; height: 20px; background: url(&quot;data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='%2300ff00'/%3E%3C/svg%3E&quot;) 0 0 / 20px 20px repeat-x"></div>
</body></html>"#;
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");

    let dl = engine.views[&view].display_list.as_ref().expect("display list");
    let fills = |r: u8, g: u8, b: u8| -> Vec<(f32, f32, f32, f32)> {
        dl.commands
            .iter()
            .filter_map(|c| match c {
                rustkit_layout::DisplayCommand::FillRect { rect, color }
                    if (color.r, color.g, color.b) == (r, g, b) =>
                {
                    Some((rect.x, rect.y, rect.width, rect.height))
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(fills(255, 0, 0), vec![(0.0, 0.0, 20.0, 20.0)], "the <img> fills its 20px box");
    assert_eq!(
        fills(0, 255, 0),
        vec![(0.0, 20.0, 20.0, 20.0), (20.0, 20.0, 20.0, 20.0)],
        "background-size 20px scales each tile"
    );
}

/// The synthesized viewBox comes with `preserveAspectRatio="none"`: a
/// square SVG image in a 40x20 `<img>` stretches to fill it, as a
/// raster does (images-intrinsic test 4 in pinned Chrome).
#[test]
fn an_svg_image_without_a_viewbox_stretches_to_its_box() {
    let html = r#"<html><head><style>body { margin: 0; } img { display: block; }</style></head><body>
<img style="width: 40px; height: 20px" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='%23ff0000'/%3E%3C/svg%3E">
</body></html>"#;
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(view, html).expect("load");

    let dl = engine.views[&view].display_list.as_ref().expect("display list");
    let red: Vec<_> = dl
        .commands
        .iter()
        .filter_map(|c| match c {
            rustkit_layout::DisplayCommand::FillRect { rect, color } if (color.r, color.g, color.b) == (255, 0, 0) => {
                Some((rect.x, rect.y, rect.width, rect.height))
            }
            _ => None,
        })
        .collect();
    assert_eq!(red, vec![(0.0, 0.0, 40.0, 20.0)], "the square stretches to the 40x20 box");
}
