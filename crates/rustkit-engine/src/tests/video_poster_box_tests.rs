//! A `<video>` with a `poster` and no media takes the poster's size and ratio, as Chrome's does (Vimeo's three players
//! were 268x0 here and 268x201 there). Pinned to Chrome for Testing 148.0.7778.216, receipt
//! `docs/diagnostics/2026-12-16/video-poster-cft148.json` (a 40x30 PNG, `video-poster-40x30.png`, served as the poster).
//! Run by `cargo test -p rustkit-engine --lib --features headless video_poster_box`.

use super::*;
use crate::script_net_tests::serve_byte_routes;

const POSTER: &[u8] = include_bytes!("../../../../docs/diagnostics/2026-12-16/video-poster-40x30.png");

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

/// The video's `clientWidth x clientHeight` once the page (and its images) has loaded; `media` is the size its
/// metadata then gives it, if any.
fn size_of(video: &str) -> String {
    size_with_media(video, None)
}

fn size_with_media(video: &str, media: Option<(u32, u32)>) -> String {
    let html = format!("<!doctype html><body style='margin:0'>{video}</body>");
    let server = serve_byte_routes(vec![("/", "text/html", html.into_bytes()), ("/p.png", "image/png", POSTER.to_vec())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt().block_on(engine.load_url(view, url)).expect("load_url");
    if let Some((w, h)) = media {
        let node = engine.views.get(&view).unwrap().document.as_ref().unwrap().get_element_by_id("m").unwrap().id.raw();
        engine.views.get(&view).unwrap().lay.media_sizes.borrow_mut().insert(node, (w, h, "rustkit-video:m@1".into()));
        engine.relayout(view).expect("relayout");
    }
    let v = engine.execute_script(view, "var m=document.getElementById('m'); m.clientWidth+'x'+m.clientHeight").unwrap();
    v.trim_start_matches("String(\"").trim_end_matches("\")").to_string()
}

fn pinned(name: &str) -> String {
    let receipt: serde_json::Value =
        serde_json::from_str(include_str!("../../../../docs/diagnostics/2026-12-16/video-poster-cft148.json")).unwrap();
    assert_eq!(receipt["chrome"], "Chrome/148.0.7778.216");
    let case = receipt["cases"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap();
    case["value"].as_str().unwrap().split('|').next().unwrap().to_string()
}

#[test]
fn a_loaded_poster_sizes_a_video_with_no_media_as_chrome_does() {
    assert_eq!(size_of("<video id=m poster=/p.png></video>"), pinned("posterNoSize"));
    assert_eq!(size_of("<video id=m poster=/p.png style='width:268px'></video>"), pinned("posterW268"));
    assert_eq!(size_of("<video id=m poster=/p.png style='height:60px'></video>"), pinned("posterHeightOnly"));
    assert_eq!(size_of("<video id=m poster=/missing.png style='width:268px'></video>"), pinned("posterBrokenW268"));
    assert_eq!(size_of("<video id=m style='width:268px'></video>"), format!("268x{}", pinned("noPosterW268")));
    assert_eq!(size_of("<video id=m></video>"), pinned("noPosterDefault"));
}

/// Once the media's metadata is in, its size and ratio win over the poster's (the poster is only what a video with no
/// media is sized by): a 32x24 video behind a loaded 40x30 poster is 32x24.
#[test]
fn media_metadata_overrides_a_loaded_poster() {
    assert_eq!(size_with_media("<video id=m poster=/p.png></video>", Some((32, 24))), "32x24");
    assert_eq!(size_with_media("<video id=m poster=/p.png style='width:100px'></video>", Some((32, 24))), "100x75");
}
