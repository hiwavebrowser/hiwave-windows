//! CAPTURE-EXACT-GLYPHS: a parity capture draws every glyph at its exact
//! size. Between frames whose text sizes change, the renderer keys a new
//! size in tenths (`glyph::SizeHistory`, #1752); a capture taken right
//! after such frames (an animation's end, back-to-back resizes) is
//! compared with Chrome and must not inherit that: its frame is the same
//! as the same page captured cold. (Driven by script, not `@keyframes`:
//! a font-size animation's end value is KEYFRAMES-FONT-SIZE-EM's, and
//! headless live turns draw no frames.)

use super::*;

const PAGE: &str = "<!doctype html><style>body{margin:0;font-family:Arial}</style>\
    <body><p id=t style='margin:4px'>quick brown fox jumps over the lazy dog 0123456789 WiWi</p>";

fn capture(engine: &mut Engine, view: EngineViewId, tag: &str) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("rustkit-capture-exact-{tag}-{}.ppm", std::process::id()));
    engine.capture_frame(view, path.to_str().unwrap()).expect("capture");
    let ppm = std::fs::read(&path).expect("frame");
    let _ = std::fs::remove_file(&path);
    ppm
}

fn view(engine: &mut Engine) -> EngineViewId {
    engine.create_headless_view(Bounds { x: 0, y: 0, width: 600, height: 40 }).expect("view")
}

#[test]
fn a_capture_after_changing_sizes_draws_glyphs_at_their_exact_size() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    // Cold: the page loaded at 13.333px and captured.
    let cold = view(&mut engine);
    engine.load_html(cold, &PAGE.replace("margin:4px", "margin:4px;font-size:13.333px")).expect("load");
    engine.render_view(cold).expect("render");
    let want = capture(&mut engine, cold, "cold");

    // Warm: the same text stepped 12 -> 12.5 -> 13.333px, each change
    // drawn as its own frame (back-to-back resizes, as an animation's last
    // frames are), and captured at once: 13.333 arrived while sizes were
    // changing, so it is keyed in tenths (13.3) until a frame at rest.
    let warm = view(&mut engine);
    engine.load_html(warm, PAGE).expect("load");
    for size in ["12px", "12.5px", "13.333px"] {
        engine
            .execute_script(warm, &format!("document.getElementById('t').style.fontSize = '{size}'"))
            .expect("script");
    }
    let got = capture(&mut engine, warm, "warm");
    assert_eq!(got.len(), want.len(), "frame sizes");
    let differ = got.iter().zip(&want).filter(|(a, b)| a != b).count();
    assert_eq!(differ, 0, "{differ} bytes of the capture after changing sizes differ from the cold capture");
}
