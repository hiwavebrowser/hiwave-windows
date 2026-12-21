//! MSE frames (MEDIA-AVF M2): a paused `<video>` fed by a MediaSource paints the frame
//! at its current position, decoded from the SourceBuffer's coded frames: nothing after
//! the init segment alone, frame 0 once the first media segment is in, frame 15 after a
//! seek to 1.55 s, under `object-fit` as a file's frame paints.
//!
//! Oracle: Chrome for Testing 148.0.7778.216 through
//! `tools/parity_oracle/media_mse_frame_log.mjs`, receipt
//! `docs/diagnostics/2026-12-07/media_mse_frame_cft148.json` (two runs, identical). The
//! page runs the oracle's recorder (`tools/parity_oracle/media_mse_rig.js`) on the same
//! fixtures (`fixtures/media/mse/av`: 10 fps, frame n a solid colour, index n % 10) and
//! the same case script; the screenshot points are compared within [`TOLERANCE`] per
//! channel (both browsers decode with VideoToolbox; the largest difference measured is
//! 5, at the edges where the scaled frame blends).
//!
//! Run by the headless engine suite (`cargo test -p rustkit-engine --lib --features
//! headless media_mse_frame_tests`).

use super::*;
use crate::media_fetch_tests::serve_media;

const RECEIPT: &str =
    include_str!("../../../../docs/diagnostics/2026-12-07/media_mse_frame_cft148.json");
const RIG: &str = include_str!("../../../../tools/parity_oracle/media_mse_rig.js");
const AV: &str = "video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"";
/// The largest per-channel difference from Chrome's pixel a point may have.
const TOLERANCE: i32 = 8;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../fixtures/media/mse/av/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
}

struct Page {
    engine: Engine,
    view: EngineViewId,
    rt: tokio::runtime::Runtime,
    _server: crate::media_fetch_tests::MediaServer,
}

impl Page {
    fn open() -> Page {
        let mut routes: Vec<(&'static str, &'static str, Vec<u8>)> = vec![(
            "/",
            "text/html",
            b"<!doctype html><style>html,body{margin:0;background:#fff}video{display:block}</style><body></body>"
                .to_vec(),
        )];
        for name in ["init.mp4", "seg1.m4s", "seg2.m4s"] {
            let path: &'static str = Box::leak(format!("/av/{name}").into_boxed_str());
            routes.push((path, "application/octet-stream", fixture(name)));
        }
        let server = serve_media(routes);
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine
            .create_headless_view(Bounds {
                x: 0,
                y: 0,
                width: 300,
                height: 200,
            })
            .expect("view");
        let url = url::Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(engine.load_url(view, url)).expect("load_url");
        engine.execute_script(view, RIG).expect("rig");
        Page {
            engine,
            view,
            rt,
            _server: server,
        }
    }

    fn read(&mut self, expr: &str) -> String {
        let value = self
            .engine
            .execute_script(self.view, &format!("String({expr})"))
            .unwrap();
        value
            .strip_prefix("String(\"")
            .and_then(|v| v.strip_suffix("\")"))
            .unwrap_or(&value)
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    }

    fn pump(&mut self) {
        self.rt.block_on(self.engine.pump_live(self.view, 16));
    }

    /// Run the oracle's case script to its result, pumping the live loop for up to 10 s.
    fn case(&mut self, style: &str, segments: &[String], seek: Option<f64>) -> serde_json::Value {
        let body = format!(
            "const rig = new Rig(); window.__rig = rig; rig.v.style.cssText = {style:?};\
             await rig.open(); rig.add(AV); await rig.append(0, '/av/init.mp4');\
             for (const s of {segments:?}) await rig.append(0, `/av/${{s}}.m4s`);\
             const seek = {seek};\
             if (seek !== null) {{ const seeked = rig.until('seeked', 3000); rig.v.currentTime = seek; await seeked; }}\
             await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));\
             const r = rig.v.getBoundingClientRect();\
             return {{ rs: rig.v.readyState, t: rig.v.currentTime, box: [r.x, r.y, r.width, r.height] }};",
            seek = seek.map_or("null".to_string(), |s| s.to_string()),
        );
        let script = format!(
            "window.__out = undefined; (async (AV) => {{ {body} }})({AV:?}).then(\
             (r) => {{ window.__out = JSON.stringify(r); }}, \
             (e) => {{ window.__out = JSON.stringify({{ failed: String(e) }}); }}); 0"
        );
        self.engine
            .execute_script(self.view, &script)
            .expect("case");
        let started = std::time::Instant::now();
        while started.elapsed() < std::time::Duration::from_secs(10) {
            self.pump();
            if self.read("window.__out !== undefined") == "true" {
                let out = self.read("window.__out");
                // As the oracle waits 200 ms before its screenshot.
                for _ in 0..4 {
                    self.pump();
                }
                return serde_json::from_str(&out).expect("case result");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!(
            "the case never finished; log so far: {}",
            self.read("JSON.stringify(window.__rig ? __rig.log : null)")
        );
    }

    /// The presented frame, as (width, RGB rows).
    fn pixels(&mut self) -> (usize, Vec<u8>) {
        let path = std::env::temp_dir().join(format!(
            "rustkit-mse-frame-{}-{:?}.ppm",
            std::process::id(),
            std::thread::current().id(),
        ));
        self.engine
            .capture_frame(self.view, path.to_str().unwrap())
            .expect("capture");
        let ppm = std::fs::read(&path).expect("frame");
        let _ = std::fs::remove_file(&path);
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
        (fields[1].parse().unwrap(), ppm[pos..].to_vec())
    }
}

fn rgb(value: &serde_json::Value) -> [u8; 3] {
    let v: Vec<u8> = serde_json::from_value(value.clone()).expect("rgb");
    [v[0], v[1], v[2]]
}

fn check(label: &str) {
    let receipt: serde_json::Value = serde_json::from_str(RECEIPT).unwrap();
    assert_eq!(receipt["chrome"], "148.0.7778.216");
    let case = receipt["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["label"] == label)
        .expect("case")
        .clone();
    let segments: Vec<String> = serde_json::from_value(case["segments"].clone()).unwrap();
    let mut page = Page::open();
    let ours = page.case(
        case["style"].as_str().unwrap(),
        &segments,
        case["seek"].as_f64(),
    );
    let mut failures = Vec::new();
    for key in ["t", "box"] {
        if ours[key] != case[key] {
            failures.push(format!("{key}: ours {}, Chrome {}", ours[key], case[key]));
        }
    }
    let (width, rgb_rows) = page.pixels();
    for point in case["points"].as_array().unwrap() {
        let (x, y) = (
            point["x"].as_u64().unwrap() as usize,
            point["y"].as_u64().unwrap() as usize,
        );
        let at = (y * width + x) * 3;
        let got = [rgb_rows[at], rgb_rows[at + 1], rgb_rows[at + 2]];
        let want = rgb(&point["rgb"]);
        if (0..3).any(|i| (got[i] as i32 - want[i] as i32).abs() > TOLERANCE) {
            failures.push(format!("({x},{y}): ours {got:?}, Chrome {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{label}: {failures:#?}");
}

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn the_init_segment_alone_paints_nothing() {
    check("init-only");
}

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn the_first_media_segment_paints_frame_0() {
    check("seg1");
}

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_seek_paints_the_frame_at_the_new_position() {
    check("seg1-2-seek-1.55");
}

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_frame_is_contained_in_a_wider_box() {
    check("seg1-contain");
}

#[test]
#[cfg_attr(windows, ignore = "Windows media backend row: this drives playback or MSE through the media backend, and Windows has none yet (see 661/663)")]
fn a_frame_covers_a_wider_box() {
    check("seg1-2-seek-1.55-cover");
}
