//! PATH2D-NO-REPARSE: what a Path2D costs to use again. A chart keeps its paths and fills them
//! many times a frame; every use used to join the path's commands to text and parse the text.
//!
//! Runs in the engine headless lib suite (`canvas_path2d_cost` filter); the timing probe is
//! `#[ignore]`d and prints (`-- --ignored --nocapture`).

use super::*;

/// Milliseconds for `n` uses of a path of `segments` lines: through a Path2D, and through the
/// context's own current path (the same work without a Path2D to convert).
fn cost(segments: usize, n: usize) -> (f64, f64, f64) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 200 }).expect("view");
    engine.load_html(view, "<html><body></body></html>").expect("load_html");
    let script = format!(
        "(function(){{ var c=document.createElement('canvas'); c.width=4; c.height=4; var x=c.getContext('2d');
var p=new Path2D(); p.moveTo(0,0); for (var i=1;i<={segments};i++) p.lineTo(i%97, (i*7)%89); p.closePath();
x.beginPath(); x.moveTo(0,0); for (var i=1;i<={segments};i++) x.lineTo(i%97, (i*7)%89); x.closePath();
var t0=Date.now(); for (var k=0;k<{n};k++) x.isPointInPath(p, 50, 50); var a=Date.now()-t0;
t0=Date.now(); for (var k=0;k<{n};k++) x.isPointInPath(50, 50); var b=Date.now()-t0;
t0=Date.now(); for (var k=0;k<{n};k++) x.fill(p); var f=Date.now()-t0;
return a+','+b+','+f; }})()"
    );
    let got = engine.execute_script(view, &script).expect("probe");
    let got = got.trim_start_matches("String(\"").trim_end_matches("\")").to_string();
    let v: Vec<f64> = got.split(',').map(|s| s.parse().unwrap()).collect();
    (v[0], v[1], v[2])
}

#[test]
#[ignore = "timing probe: -- --ignored --nocapture"]
fn probe_the_cost_of_reusing_a_path2d() {
    for segments in [10, 100, 1000] {
        let (path2d, current, fill) = cost(segments, 300);
        eprintln!("segments={segments}: isPointInPath(path)={path2d} ms, isPointInPath(current)={current} ms, fill(path)={fill} ms (x300)");
    }
}

/// Parses of Path2D text while `script` runs on a fresh page.
fn parses_during(script: &str) -> u64 {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 200 }).expect("view");
    engine.load_html(view, "<html><body></body></html>").expect("load_html");
    let before = rustkit_bindings::path_parses();
    let got = engine.execute_script(view, script).expect("script");
    assert!(got.contains("ok"), "{got}");
    rustkit_bindings::path_parses() - before
}

const SETUP: &str = "var c=document.createElement('canvas'); c.width=8; c.height=8; var x=c.getContext('2d');
var p=new Path2D(); p.moveTo(0,0); for (var i=1;i<=100;i++) p.lineTo(i%7, (i*3)%5); p.closePath();";

/// A path used a thousand times is turned from text into a path once, not a thousand times.
#[test]
fn a_reused_path2d_is_parsed_once() {
    let parses = parses_during(&format!(
        "(function(){{ {SETUP} for (var k=0;k<250;k++) {{ x.fill(p); x.stroke(p); x.clip(p); x.isPointInPath(p,1,1); x.isPointInStroke(p,1,1); }} return 'ok'; }})()"
    ));
    assert!(parses <= 1, "{parses} parses for 1250 uses of one path");
}

/// A path that grew after its first use is parsed again, once, and the new part is drawn: the
/// cache is keyed by what the path holds, not by the object.
#[test]
fn a_path2d_that_grew_is_parsed_again_once_and_a_copy_once() {
    let parses = parses_during(&format!(
        "(function(){{ {SETUP} x.isPointInPath(p,1,1); p.lineTo(7,7); for (var k=0;k<50;k++) x.isPointInPath(p,1,1);
var q=new Path2D(p); for (var k=0;k<50;k++) x.isPointInPath(q,1,1); return 'ok'; }})()"
    ));
    assert_eq!(parses, 3, "first use, after growing, and the copy");
}
