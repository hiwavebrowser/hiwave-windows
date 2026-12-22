//! SCROLL-LAG phase 1: the frame log (`HIWAVE_FRAME_LOG=1`, `frame_log.rs`). One JSON line per
//! presented frame; `tools/frames/summarize.py` reads these names. Shapes and counts only: no test
//! here bounds a time.

use super::*;
use crate::frame_log::{self, PageWork, PresentWork};
use crate::script_net_tests::serve_routes;

/// A page several screens tall, with a scroll listener that restyles a box.
const TALL: &str = "<html><body style='margin:0'>\
    <div id=d style='height:20px;background:#c33'></div>\
    <div style='height:4000px;background:linear-gradient(#fff,#36c)'></div>\
    <script>addEventListener('scroll', function () {\
      document.getElementById('d').style.width = (scrollY % 300) + 'px'; });</script>\
    </body></html>";

fn page_work() -> PageWork {
    PageWork {
        thread: "main".to_string(),
        view: 3,
        role: "page",
        url: "https://www.example.test/sch/i.html".to_string(),
        input: Some(frame_log::InputNote {
            kind: "trackpad",
            dx: 0.0,
            dy: -12.5,
            phase: "changed",
            events: 2,
        }),
        input_wait_ms: Some(9.0),
        dispatch_ms: 0.25,
        script_ms: 4.0,
        style_ms: 6.0,
        layout_ms: 5.0,
        paint_ms: 2.0,
        elements_restyled: 120,
        boxes_laid_out: 900,
        display_items: 3000,
        layout_passes: 1,
        style_builds: 1,
        full_rebuilds: 1,
    }
}

fn present_work() -> PresentWork {
    PresentWork {
        thread: "main".to_string(),
        acquire_wait_ms: 0.5,
        raster_ms: 3.0,
        present_ms: 0.25,
        commands: 3000,
        culled: 2500,
        indexed_skipped: 2400,
        index_rebuilt: true,
        rebuilds: 2,
        per_pass: true,
        quads: 800,
        draws: 12,
        gradient_bakes: 2,
        gradient_bake_ms: 0.75,
    }
}

/// Every field `summarize.py` reads is in the line, with the phases split and each phase's thread
/// named, the page's work counters, and the long-frame marks.
#[test]
fn a_frame_line_holds_every_phase_its_threads_counters_and_marks() {
    let line = frame_log::frame_line(
        1234.5,
        16.0,
        3,
        7,
        42,
        true,
        Some(&page_work()),
        &present_work(),
        Some(31.0),
    );
    let v: serde_json::Value = serde_json::from_str(&line).expect("one JSON object");
    assert!(!line.contains('\n'), "one line");
    assert_eq!(v["t_ms"], 1234.5);
    assert_eq!(v["interval_ms"], 16.0);
    assert_eq!(v["view"], 3);
    assert_eq!(v["role"], "page");
    assert_eq!(v["url"], "https://www.example.test/sch/i.html");
    assert_eq!(v["nav"], 7);
    assert_eq!(v["generation"], 42);
    assert_eq!(v["new"], true);
    assert_eq!(v["input"]["kind"], "trackpad");
    assert_eq!(v["input"]["dy"], -12.5);
    assert_eq!(v["input"]["phase"], "changed");
    assert_eq!(v["input"]["events"], 2);
    assert_eq!(v["input_to_present_ms"], 31.0);
    // Latency, not work: not in frame_ms below.
    assert_eq!(v["input_wait_ms"], 9.0);
    let phases = &v["phases_ms"];
    for (name, ms) in [
        ("dispatch", 0.25),
        ("script", 4.0),
        ("style", 6.0),
        ("layout", 5.0),
        ("paint", 2.0),
        ("raster", 3.0),
        ("present", 0.25),
    ] {
        assert_eq!(phases[name], ms, "{name}");
    }
    assert_eq!(v["threads"]["page"], "main");
    assert_eq!(v["threads"]["present"], "main");
    assert_eq!(v["counters"]["elements_restyled"], 120);
    assert_eq!(v["counters"]["boxes_laid_out"], 900);
    assert_eq!(v["counters"]["display_items"], 3000);
    assert_eq!(v["counters"]["full_rebuild"], true);
    assert_eq!(v["raster"]["commands"], 3000);
    assert_eq!(v["raster"]["culled"], 2500);
    assert_eq!(v["raster"]["indexed_skipped"], 2400);
    assert_eq!(v["raster"]["index_rebuilt"], true);
    assert_eq!(v["raster"]["rebuilds"], 2);
    assert_eq!(v["raster"]["per_pass"], true);
    // SCROLL-LAG-2 A2b: the draws issued and the gradients baked this frame, and the bake time.
    assert_eq!(v["raster"]["draws"], 12);
    assert_eq!(v["raster"]["gradient_bakes"], 2);
    assert_eq!(v["raster"]["gradient_bake_ms"], 0.75);
    // Waiting, not work: not in frame_ms below.
    assert_eq!(v["acquire_wait_ms"], 0.5);
    // 0.25 + 4 + 6 + 5 + 2 + 3 + 0.25
    assert_eq!(v["frame_ms"], 20.5);
    assert_eq!(v["over_16ms"], true);
    assert_eq!(v["over_50ms"], false);
}

/// A redraw of a frame already shown (a resize, the one-second refresh) did no page work: its page
/// phases are 0, its page thread and input are null, and it is not `new`.
#[test]
fn a_redraw_has_no_page_work() {
    let line = frame_log::frame_line(10.0, 1000.0, 3, 7, 42, false, None, &present_work(), None);
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["new"], false);
    assert!(v["input"].is_null());
    assert!(v["threads"]["page"].is_null());
    assert!(v["url"].is_null());
    assert_eq!(v["phases_ms"]["script"], 0.0);
    assert_eq!(v["counters"]["full_rebuild"], false);
    assert_eq!(v["frame_ms"], 3.25);
    assert_eq!(v["over_16ms"], false);
}

/// SCROLL-LAG-2 A4: the surface acquire is the wait for the next vsync's drawable, not work. A
/// frame that waited 15 ms for its drawable and worked 5 ms is a 5 ms frame, not a long one: the
/// wait is its own field, `acquire_wait_ms`, outside `frame_ms`, the phases and the long marks.
#[test]
fn the_acquire_wait_is_not_frame_work() {
    let mut page = page_work();
    page.dispatch_ms = 0.0;
    page.script_ms = 1.0;
    page.style_ms = 0.0;
    page.layout_ms = 0.0;
    page.paint_ms = 1.0;
    let mut present = present_work();
    present.acquire_wait_ms = 15.0;
    present.raster_ms = 2.5;
    present.present_ms = 0.5;
    let v: serde_json::Value = serde_json::from_str(&frame_log::frame_line(
        0.0,
        16.7,
        1,
        1,
        1,
        true,
        Some(&page),
        &present,
        None,
    ))
    .unwrap();
    assert_eq!(v["acquire_wait_ms"], 15.0);
    assert_eq!(v["frame_ms"], 5.0, "1 + 1 + 2.5 + 0.5, the wait left out");
    assert_eq!(v["over_16ms"], false);
    assert_eq!(v["over_50ms"], false);
    assert!(
        v["phases_ms"].get("composite").is_none(),
        "the wait is not a phase: {}",
        v["phases_ms"]
    );
}

/// Over 50 ms is also over 16.7.
#[test]
fn a_long_frame_is_marked_twice() {
    let mut page = page_work();
    page.script_ms = 60.0;
    let v: serde_json::Value = serde_json::from_str(&frame_log::frame_line(
        0.0,
        0.0,
        1,
        1,
        1,
        true,
        Some(&page),
        &present_work(),
        None,
    ))
    .unwrap();
    assert_eq!(v["over_16ms"], true);
    assert_eq!(v["over_50ms"], true);
}

/// Off (the default), nothing is written and no page work is taken.
#[test]
fn off_writes_nothing() {
    let lines = frame_log::capture_for_this_thread(false);
    let server = serve_routes(vec![("/", "text/html", TALL.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(
        view,
        Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap(),
    ))
    .expect("load");
    let _ = engine.wheel_phase_at(view, 100.0, 100.0, 0.0, -120.0, true, true);
    assert!(lines.borrow().is_empty(), "{:?}", lines.borrow());
}

/// A headless page scrolled by a trackpad gesture writes frames: the scroll's own frame carries
/// the input (its delta and phase), and the frame the scroll listener's restyle makes follows with
/// style work and the elements it restyled.
#[test]
fn a_headless_scroll_writes_its_frames() {
    let lines = frame_log::capture_for_this_thread(true);
    let server = serve_routes(vec![("/", "text/html", TALL.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(
        view,
        Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap(),
    ))
    .expect("load");
    let loaded = lines.borrow().len();
    assert!(loaded > 0, "the load presented at least one frame");
    for (i, dy) in [-40.0, -40.0, -40.0].into_iter().enumerate() {
        engine
            .wheel_phase_at(view, 100.0, 100.0, 0.0, dy, true, i == 0)
            .expect("wheel");
        rt.block_on(engine.pump_live(view, 20));
    }
    let frames: Vec<serde_json::Value> = lines.borrow()[loaded..]
        .iter()
        .map(|l| serde_json::from_str(l).expect("JSON line"))
        .collect();
    let scrolled: Vec<&serde_json::Value> =
        frames.iter().filter(|f| !f["input"].is_null()).collect();
    assert_eq!(scrolled.len(), 3, "one frame per wheel step: {frames:#?}");
    assert_eq!(scrolled[0]["input"]["kind"], "trackpad");
    assert_eq!(scrolled[0]["input"]["phase"], "began");
    assert_eq!(scrolled[1]["input"]["phase"], "changed");
    assert_eq!(scrolled[0]["input"]["dy"], -40.0);
    for f in &frames {
        assert_eq!(f["new"], true);
        assert_eq!(f["role"], "page");
        assert!(
            f["url"].as_str().unwrap().starts_with("http://127.0.0.1:"),
            "{f}"
        );
        assert!(f["threads"]["present"].is_string());
        assert!(f["frame_ms"].as_f64().unwrap() >= 0.0);
    }
    assert!(
        frames
            .iter()
            .any(|f| f["counters"]["elements_restyled"].as_u64().unwrap() > 0),
        "the listener's restyle shows as restyled elements: {frames:#?}"
    );
}

/// R2 on #1857: an input that waits for its frame is not work. A wheel step noted, then 60 ms
/// idle, then a scroll that draws at once: the wait is `input_wait_ms`, outside the frame's work
/// and its long-frame marks, and dispatch is only the time inside input handling.
#[test]
fn an_input_frame_that_does_no_work_is_not_long() {
    let lines = frame_log::capture_for_this_thread(true);
    let server = serve_routes(vec![("/", "text/html", TALL.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(
        view,
        Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap(),
    ))
    .expect("load");
    let loaded = lines.borrow().len();
    frame_log::note_wheel(0.0, -40.0, true, true);
    std::thread::sleep(std::time::Duration::from_millis(60));
    assert!(
        engine.scroll_view(view, 0.0, -40.0).expect("scroll"),
        "the page scrolled"
    );
    let frames: Vec<serde_json::Value> = lines.borrow()[loaded..]
        .iter()
        .map(|l| serde_json::from_str(l).expect("JSON line"))
        .collect();
    let f = frames
        .iter()
        .find(|f| !f["input"].is_null())
        .unwrap_or_else(|| panic!("an input frame: {frames:#?}"));
    // Margins for a loaded runner: the wait is 60 ms, the scroll's own work a few.
    assert!(
        f["input_wait_ms"].as_f64().unwrap_or(0.0) >= 50.0,
        "the wait is reported: {f}"
    );
    assert!(
        f["phases_ms"]["dispatch"].as_f64().unwrap() < 30.0,
        "dispatch is not the wait: {f}"
    );
    assert!(
        f["frame_ms"].as_f64().unwrap() < 40.0,
        "the wait is not the frame's work: {f}"
    );
    assert_eq!(f["over_50ms"], false, "{f}");
}
