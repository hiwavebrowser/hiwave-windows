//! MM-COUNT-CHANGE-FRAMES: the frame that changes how many elements a page shows does work in
//! proportion to the change and to what is shown, not to every element the page holds.
//! MotionMark's Multiply keeps every tile in the document (`display: none`) and reveals more of
//! them as its ramp goes up: on develop that frame restyles the whole document (1,500 tiles:
//! 1,526 elements and 95-207 ms, against 13-63 on the frames between) because the paint-only
//! script restyle path refuses a box that came or went (`script: a box came or went`) and the
//! full build restyles every element, hidden or not. Counters gate this, wall-clock is only
//! printed. The page follows MotionMark 1.3.2 `core/resources/multiply.js` (tile
//! `display none -> block` and a per-frame `transform` and `background-color` on each shown
//! tile); the counts are the engine's own `work_counters`.
//! Run by `cargo test -p rustkit-engine --lib --features headless mm_count_change_tests`
//! (batch gate stage 1).

use super::*;
use crate::work_counters::{force_on_for_this_thread, work_counters};

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

fn engine_with(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    engine.load_html(view, page).expect("load_html");
    (engine, view)
}

/// `total` tiles, hidden; `tune(n)` shows `n` more, `animate(t)` is one frame's writes.
fn multiply(total: usize) -> String {
    format!(
        "<!doctype html><style>body{{margin:0}}.tile{{position:absolute}}\
.div-0{{background:#f00}}.div-1{{background:#0f0}}.div-2{{background:#00f}}.div-3{{background:#ff0}}\
.div-4{{background:#0ff}}.div-5{{background:#f0f}}.div-6{{background:#888}}</style>\
<div id=stage style='position:relative;width:800px;height:600px'></div><script>\
var tiles=[],idx=0,total={total},stage=document.getElementById('stage');\
for(var i=0;i<total;i++){{var d=document.createElement('div');d.className='tile div-'+(i%7);\
d.style.left=(i*13%760)+'px';d.style.top=(i*7%560)+'px';d.style.width='20px';d.style.height='20px';\
d.style.display='none';stage.appendChild(d);tiles.push({{e:d,r:i*3,a:false}})}}\
window.tune=function(c){{idx=Math.max(0,Math.min(idx+c,total))}};\
window.animate=function(t){{for(var i=0;i<idx;i++){{var k=tiles[i];k.a=true;k.e.style.display='block';k.r+=3;\
k.e.style.transform='rotate('+k.r+'deg)';k.e.style.backgroundColor='hsla('+(t%360)+',100%,50%,0.5)'}}\
for(var i=idx;i<total&&tiles[i].a;i++){{tiles[i].a=false;tiles[i].e.style.display='none'}}}};</script>"
    )
}

/// One frame: `script`, then the live turn. The elements restyled and boxes laid out, and the
/// milliseconds (printed, never asserted).
fn frame(engine: &mut Engine, view: EngineViewId, script: &str) -> (u64, u64) {
    let before = work_counters().unwrap();
    let started = std::time::Instant::now();
    engine.execute_script(view, script).unwrap();
    rt().block_on(engine.pump_live(view, 16));
    let done = work_counters().unwrap().since(&before);
    eprintln!(
        "frame {script:<28} restyled={:5} laid={:4} items={:4} {:6.1} ms ",
        done.elements_restyled,
        done.boxes_laid_out,
        done.display_items,
        started.elapsed().as_secs_f64() * 1000.0
    );
    (done.elements_restyled, done.boxes_laid_out)
}

#[test]
fn the_frame_that_shows_more_tiles_restyles_what_is_shown_not_the_whole_document() {
    force_on_for_this_thread(true);
    // On, whatever `RUSTKIT_SCRIPT_SPLICE` says: a verify sweep builds twice and counts both.
    set_script_splice_for_test(Some(ScriptSplice::On));
    let total = 600;
    let (mut engine, view) = engine_with(&multiply(total));
    // The ramp's first steps, and a few frames between: the steady state at 40 tiles shown.
    for step in 0..4 {
        frame(&mut engine, view, "tune(10);animate(1);1");
        for t in 0..3 {
            frame(&mut engine, view, &format!("animate({});1", 2 + step * 3 + t));
        }
    }
    let (steady, _) = frame(&mut engine, view, "animate(99);1");
    assert!(steady <= 60, "a frame between steps restyles the shown tiles (40): {steady}");
    // The step: 10 more tiles show. 50 shown, 10 of them new; the other 550 are still hidden.
    let (stepped, laid) = frame(&mut engine, view, "tune(10);animate(100);1");
    set_script_splice_for_test(None);
    force_on_for_this_thread(false);
    assert!(stepped <= 4 * 50 + 50, "the step restyles about what is shown (50), not all {total}: {stepped}");
    assert!(laid <= 4 * 50 + 50, "and lays out about what is shown: {laid}");
}

/// The splice is checked against a full build beside it (`RUSTKIT_SCRIPT_SPLICE=verify`): the
/// fixture's steps splice, and the tree they splice is the one a full build gives.
#[test]
fn the_spliced_tree_is_the_tree_a_full_build_gives() {
    force_on_for_this_thread(true);
    set_script_splice_for_test(Some(ScriptSplice::Verify));
    let (hits, differences) = (splices_for_test().0, splice_mismatches_for_test());
    let (mut engine, view) = engine_with(&multiply(300));
    for step in 0..5 {
        frame(&mut engine, view, "tune(10);animate(1);1");
        frame(&mut engine, view, &format!("animate({});1", 2 + step));
    }
    // Hide some again: boxes go.
    frame(&mut engine, view, "tune(-20);animate(50);1");
    frame(&mut engine, view, "animate(51);1");
    set_script_splice_for_test(None);
    force_on_for_this_thread(false);
    assert!(splices_for_test().0 - hits >= 4, "the steps splice: {:?}", splices_for_test());
    assert_eq!(splice_mismatches_for_test() - differences, 0, "no splice differs from a full build");
}

/// A sheet that names `:indeterminate` makes one radio button's `checked` write restyle its group,
/// which the written element alone does not say: no splice is taken, so none can differ from a
/// full build (`RUSTKIT_SCRIPT_SPLICE=verify` found `ind_radio_subject` of the indeterminate suite).
#[test]
fn a_write_that_restyles_a_radio_group_is_not_spliced() {
    force_on_for_this_thread(true);
    set_script_splice_for_test(Some(ScriptSplice::Verify));
    let (hits, differences) = (splices_for_test().0, splice_mismatches_for_test());
    let page = "<!doctype html><style>#a:indeterminate{color:rgb(8,8,8)}</style>\
<input id=a type=radio name=g><input id=b type=radio name=g><p id=p>x</p>";
    let (mut engine, view) = engine_with(page);
    frame(&mut engine, view, "document.getElementById('p').style.color='red';1");
    frame(&mut engine, view, "document.getElementById('b').checked=true;1");
    let undo = "document.getElementById('b').checked=false;document.getElementById('p').style.color='blue';1";
    frame(&mut engine, view, undo);
    let colour = engine.execute_script(view, "getComputedStyle(document.getElementById('a')).color").unwrap();
    set_script_splice_for_test(None);
    force_on_for_this_thread(false);
    assert_eq!(splice_mismatches_for_test() - differences, 0, "no splice differs from a full build");
    assert_eq!(splices_for_test().0 - hits, 0, "the document names :indeterminate, so nothing splices");
    assert!(colour.contains("rgb(8, 8, 8)"), "a is indeterminate again: {colour}");
}

/// RustKit computes no CSS counters yet (`content: counter(x)` gives no string). When it does, a box
/// that comes or goes, or a written box whose counter properties changed, numbers boxes no write
/// reached, so `spliced_build` must refuse the splice for a kept tree that uses counters (the note
/// there says so). This test fails when `counter()` starts to compute, to send you to that note.
#[test]
fn counters_do_not_compute_yet_so_the_splice_need_not_refuse_them() {
    assert_eq!(
        rustkit_css::content::content_string("counter(item)"),
        None,
        "counter() now computes: make spliced_build refuse a splice when the kept tree uses counters"
    );
}
