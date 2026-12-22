//! IDLE-RELAYOUT-FULL-REBUILD (F1): a paint-only animation frame whose
//! boxes are all out of view builds no display list and paints nothing.
//!
//! railway.com, idle on a replay: 385 of 392 animation frames in 10 s
//! changed only the logo and tweet marquees, ~7,800 px below an 800 px
//! viewport, and each frame still built the whole display list and
//! rendered it (6 ms + 24 ms). Chrome paints nothing for an animation
//! out of view.
//!
//! The frame still moves the boxes (script reads and hit tests see it).
//! The list is built when something paints: a scroll, or a frame in view.
//! Every test compares what is painted with a full relayout's list at
//! the same clock.

use super::*;
use crate::script_net_tests::serve_routes;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn load(page: &str) -> (Engine, EngineViewId, crate::script_net_tests::Server) {
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt().block_on(engine.load_url(view, url)).expect("load_url");
    (engine, view, server)
}

fn frame(engine: &mut Engine, view: EngineViewId) {
    rt().block_on(engine.pump_live(view, 16));
}

fn painted_frames(engine: &Engine, view: EngineViewId) -> u32 {
    engine
        .relayout_stats(view)
        .expect("view")
        .animation_frames_painted
}

fn relayouts(engine: &Engine, view: EngineViewId) -> u32 {
    engine.relayout_stats(view).expect("view").relayouts
}

/// Display lists built for the view so far (a new list is a new frame generation).
fn lists(engine: &Engine, view: EngineViewId) -> u64 {
    engine.views[&view].frame_generation
}

fn list(engine: &Engine, view: EngineViewId) -> String {
    format!(
        "{:?}",
        engine.views[&view]
            .display_list
            .as_ref()
            .expect("a display list")
            .commands
    )
}

/// What the view would commit now: its list as a render leaves it.
fn rendered_list(engine: &mut Engine, view: EngineViewId) -> String {
    engine.render(view).expect("render");
    list(engine, view)
}

fn list_by_a_full_relayout(engine: &mut Engine, view: EngineViewId) -> String {
    engine.relayout(view).expect("relayout");
    list(engine, view)
}

const MARQUEE: &str =
    "@keyframes slide{from{transform:translateX(0)}to{transform:translateX(-400px)}}\
     @keyframes tint{from{color:rgb(255,0,0)}to{color:rgb(0,0,255)}}";

/// A marquee and a colour animation 5,000 px below a 600 px viewport:
/// each frame is painted without layout, and none builds a list.
#[test]
fn an_animation_out_of_view_builds_no_display_list() {
    let (mut engine, view, _server) = load(&format!(
        "<!doctype html><style>body{{margin:0;font:16px sans-serif}}{MARQUEE}\
         #m{{width:800px;height:40px;background:red;animation:slide 2s linear infinite}}\
         #c{{animation:tint 2s linear infinite}}</style>\
         <div style='height:5000px'>top</div><div id=m>logos</div><p id=c>tweets</p>"
    ));
    let (frames0, relayouts0, lists0) = (
        painted_frames(&engine, view),
        relayouts(&engine, view),
        lists(&engine, view),
    );
    for _ in 0..10 {
        frame(&mut engine, view);
    }
    assert_eq!(
        painted_frames(&engine, view),
        frames0 + 10,
        "each frame is an animation frame"
    );
    assert_eq!(relayouts(&engine, view), relayouts0, "no frame lays out");
    assert_eq!(
        lists(&engine, view),
        lists0,
        "no frame out of view builds a display list"
    );
}

/// After frames out of view, a scroll to the marquee paints it where the
/// clock has it: the list a full relayout paints.
#[test]
fn a_scroll_to_an_animation_out_of_view_paints_its_current_frame() {
    let (mut engine, view, _server) = load(&format!(
        "<!doctype html><style>body{{margin:0;font:16px sans-serif}}{MARQUEE}\
         #m{{width:800px;height:40px;background:red;animation:slide 2s linear infinite}}\
         #c{{animation:tint 2s linear infinite}}</style>\
         <div style='height:5000px'>top</div><div id=m>logos</div><p id=c>tweets</p>"
    ));
    for _ in 0..10 {
        frame(&mut engine, view);
    }
    assert!(
        engine.scroll_view(view, 0.0, -4800.0).unwrap(),
        "the page scrolls"
    );
    let painted = rendered_list(&mut engine, view);
    assert_eq!(
        painted,
        list_by_a_full_relayout(&mut engine, view),
        "after the scroll"
    );
    // In view, each frame builds its list again.
    for i in 0..3 {
        let before = lists(&engine, view);
        frame(&mut engine, view);
        assert_eq!(
            lists(&engine, view),
            before + 1,
            "frame {i} in view builds a list"
        );
        let painted = list(&engine, view);
        assert_eq!(
            painted,
            list_by_a_full_relayout(&mut engine, view),
            "frame {i} in view"
        );
    }
}

/// The control: the same marquee in view builds a list every frame.
#[test]
fn an_animation_in_view_builds_a_list_every_frame() {
    let (mut engine, view, _server) = load(&format!(
        "<!doctype html><style>body{{margin:0}}{MARQUEE}\
         #m{{width:800px;height:40px;background:red;animation:slide 2s linear infinite}}</style>\
         <div id=m>logos</div><div style='height:5000px'></div>"
    ));
    let lists0 = lists(&engine, view);
    for _ in 0..5 {
        frame(&mut engine, view);
    }
    assert_eq!(lists(&engine, view), lists0 + 5);
}

/// A box below the viewport whose transform brings it into view is
/// painted once any of it is in view (its transformed bounds are what
/// count, not its laid-out box).
#[test]
fn a_transform_that_brings_a_box_into_view_paints_it() {
    let (mut engine, view, _server) = load(
        "<!doctype html><style>body{margin:0}\
         @keyframes rise{from{transform:translateY(0)}to{transform:translateY(-1000px)}}\
         #r{width:100px;height:100px;background:blue;animation:rise 320ms linear forwards}</style>\
         <div style='height:1200px'></div><div id=r></div><div style='height:2000px'></div>",
    );
    for i in 0..24 {
        frame(&mut engine, view);
        let painted = rendered_list(&mut engine, view);
        assert_eq!(
            painted,
            list_by_a_full_relayout(&mut engine, view),
            "frame {i}"
        );
    }
}

/// An animated box under a `position: fixed` ancestor is painted at the
/// viewport whatever its laid-out place: it is never taken as out of view.
#[test]
fn an_animation_under_a_fixed_ancestor_is_painted() {
    let (mut engine, view, _server) = load(&format!(
        "<!doctype html><style>body{{margin:0}}{MARQUEE}\
         #f{{position:fixed;top:0;left:0;width:800px}}\
         #m{{width:800px;height:40px;background:red;animation:slide 2s linear infinite}}</style>\
         <div style='height:5000px'></div><div id=f><div id=m></div></div>"
    ));
    let lists0 = lists(&engine, view);
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    assert_eq!(lists(&engine, view), lists0 + 3);
}

/// railway's shape: the marquee's track slides inside a wrapper that clips
/// its overflow, out of view. The wrapper bounds where it paints.
#[test]
fn a_marquee_inside_a_clipping_wrapper_out_of_view_builds_no_list() {
    let (mut engine, view, _server) = load(&format!(
        "<!doctype html><style>body{{margin:0}}{MARQUEE}\
         .wrap{{overflow:hidden;width:800px}}\
         .track{{display:flex;width:2400px;animation:slide 2s linear infinite}}\
         .track div{{width:200px;height:40px;background:red}}</style>\
         <div style='height:5000px'></div>\
         <div class=wrap><div class=track><div></div><div></div><div></div></div></div>"
    ));
    let lists0 = lists(&engine, view);
    for _ in 0..10 {
        frame(&mut engine, view);
    }
    assert_eq!(
        lists(&engine, view),
        lists0,
        "no frame out of view builds a display list"
    );
    assert!(
        engine.scroll_view(view, 0.0, -4800.0).unwrap(),
        "the page scrolls"
    );
    let painted = rendered_list(&mut engine, view);
    assert_eq!(
        painted,
        list_by_a_full_relayout(&mut engine, view),
        "after the scroll"
    );
}

/// A positioned box under a clipping wrapper out of view may paint outside
/// the wrapper (its containing block is above it): it is painted.
#[test]
fn a_positioned_box_that_escapes_a_clip_is_painted() {
    let (mut engine, view, _server) = load(&format!(
        "<!doctype html><style>body{{margin:0}}{MARQUEE}\
         .wrap{{overflow:hidden;width:800px;height:40px}}\
         #a{{position:absolute;top:0;left:0;width:100px;height:40px;background:red;animation:slide 2s linear infinite}}</style>\
         <div style='height:5000px'></div><div class=wrap><div id=a></div></div>"
    ));
    let lists0 = lists(&engine, view);
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    assert_eq!(lists(&engine, view), lists0 + 3);
}
