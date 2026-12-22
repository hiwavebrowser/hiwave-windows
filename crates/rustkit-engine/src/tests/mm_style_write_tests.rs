//! MM-STYLE-WRITE-NO-MOVE: a frame whose only writes are colour and transform on some tiles does
//! work in proportion to those tiles and to the document once, not to their product. On
//! MotionMark Multiply's shape (200 writes a frame on a document of thousands of boxes) every
//! write's box was found by a walk of the whole box tree, five times over. Counters gate,
//! wall-clock is printed. Run by `cargo test -p rustkit-engine --lib --features headless mm_style_write_tests`
//! (batch gate stage 1).

use super::*;
use crate::work_counters::{force_on_for_this_thread, work_counters};

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

/// `total` shown absolutely positioned tiles; `paint(a, b)` writes colour and transform on two.
fn page(total: usize) -> String {
    format!(
        "<!doctype html><style>body{{margin:0}}.tile{{position:absolute;width:20px;height:20px;\
background:#f00}}</style><div id=stage style='position:relative;width:800px;height:600px'></div>\
<script>var tiles=[],stage=document.getElementById('stage');\
for(var i=0;i<{total};i++){{var d=document.createElement('div');d.className='tile';\
d.style.left=(i*13%760)+'px';d.style.top=(i*7%560)+'px';stage.appendChild(d);tiles.push(d)}}\
window.paint=function(a,b,t){{tiles[a].style.transform='rotate('+t+'deg)';\
tiles[b].style.backgroundColor='hsl('+(t%360)+',100%,50%)'}};\
window.many=function(n,t){{for(var i=0;i<n;i++){{var k=tiles[(i*53)%tiles.length];\
k.style.transform='rotate('+(t+i)+'deg)';k.style.backgroundColor='hsl('+((t+i)%360)+',100%,50%)'}}}};</script>"
    )
}

fn frame(engine: &mut Engine, view: EngineViewId, script: &str) -> (u64, u64, u64) {
    let before = work_counters().unwrap();
    let visits = box_lookup_visits_for_test();
    let stages = crate::frame_stages::frame_stage_totals();
    let started = std::time::Instant::now();
    engine.execute_script(view, script).unwrap();
    rt().block_on(engine.pump_live(view, 16));
    let done = work_counters().unwrap().since(&before);
    let looked = box_lookup_visits_for_test() - visits;
    let now = crate::frame_stages::frame_stage_totals();
    eprintln!(
        "  build {:.1} display_list {:.1} layout {:.1} script {:.1} ms",
        now.build_ms - stages.build_ms,
        now.display_list_ms - stages.display_list_ms,
        now.layout_ms - stages.layout_ms,
        now.script_ms - stages.script_ms
    );
    eprintln!(
        "frame {script:<16} restyled={:5} laid={:5} items={:5} lookups={looked:8} miss={:?} {:6.1} ms",
        done.elements_restyled,
        done.boxes_laid_out,
        done.display_items,
        last_restyle_miss_for_test(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    (done.elements_restyled, done.boxes_laid_out, looked)
}

fn engine_with(total: usize) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    engine.load_html(view, &page(total)).expect("load_html");
    (engine, view)
}

#[test]
fn two_writes_restyle_two_tiles() {
    force_on_for_this_thread(true);
    let (mut engine, view) = engine_with(600);
    for t in 1..4 {
        frame(&mut engine, view, &format!("paint(3,5,{t});1"));
    }
    let (restyled, laid, _) = frame(&mut engine, view, "paint(3,5,9);1");
    force_on_for_this_thread(false);
    assert!(restyled <= 10 && laid == 0, "restyled {restyled}, laid {laid}");
}

/// 200 tiles of 1,200 are written each frame: the box of each is found without a walk of the
/// whole tree per write. A full tree walk is about 1,203 boxes; the frame may walk it a few times
/// (the kept tree, the laid tree) but not once per write and use.
#[test]
fn a_frame_of_many_writes_finds_each_box_without_walking_the_tree_for_it() {
    force_on_for_this_thread(true);
    let total = 1200;
    let (mut engine, view) = engine_with(total);
    for t in 1..4 {
        frame(&mut engine, view, &format!("many(200,{t});1"));
    }
    let (restyled, laid, looked) = frame(&mut engine, view, "many(200,50);1");
    force_on_for_this_thread(false);
    assert!(restyled <= 4 * 200 && laid == 0, "the short path is taken: restyled {restyled}, laid {laid}");
    assert!(looked <= 10 * (total as u64 + 3), "box lookups visited {looked} boxes for 200 writes on {total}");
}
