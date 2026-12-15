//! P4 work counters part 2 (perf-measurement track): the engine's counts of a page load (style,
//! layout, display list), the same for the same page, and none with the counters off. Counts only:
//! no test here reads a clock.
//!
//! Runs in: `cargo test -p rustkit-engine --lib --features headless work_counters_tests` (the
//! headless engine suite, gate stage 1).

use super::*;
use crate::script_net_tests::serve_routes;
use crate::work_counters::{
    force_on_for_this_thread, work_counters, work_counters_final_collection, WorkCounters,
};

/// Twenty styled rows and a script that writes to one of them.
const PAGE: &str = "<!DOCTYPE html><html><head><style>\
    .row { margin: 2px; padding: 4px; background: #def; border: 1px solid #89a }\
    .row:nth-child(2n) { background: #fed }\
    </style></head><body>\
    <div id=list></div>\
    <script>\
    var list = document.getElementById('list');\
    for (var i = 0; i < 20; i++) { var d = document.createElement('div'); d.className = 'row';\
      d.textContent = 'row ' + i; list.appendChild(d); }\
    var objs = []; for (var j = 0; j < 500; j++) { objs.push({ j: j, s: 'x' + j }); }\
    </script></body></html>";

fn load_counted(page: &str) -> WorkCounters {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds::new(0, 0, 400, 300))
        .expect("headless view");
    let before = work_counters().expect("counting is on");
    engine.load_html(view, page).expect("load_html");
    engine.relayout(view).expect("relayout");
    work_counters().expect("counting is on").since(&before)
}

#[test]
fn a_page_load_counts_its_style_layout_display_list_and_script_work_the_same_each_time() {
    force_on_for_this_thread(true);
    // The first load warms what a process keeps across documents (the UA sheet, fonts, interned
    // names); the gate's runs are one process per case, so the next two are what it compares.
    load_counted(PAGE);
    let a = load_counted(PAGE);
    let b = load_counted(PAGE);
    force_on_for_this_thread(false);
    // The peak is a maximum since the thread started (one process per case in the gate), not a
    // difference: everything else must match.
    let unpeaked = |w: WorkCounters| WorkCounters {
        gc_peak_survivor_bytes: 0,
        ..w
    };
    assert_eq!(
        unpeaked(a),
        unpeaked(b),
        "the same page counted differently"
    );
    assert!(a.style_recalcs >= 1, "{a:?}");
    assert!(a.elements_restyled >= 20, "20 rows at least: {a:?}");
    assert!(a.layout_passes >= 1, "{a:?}");
    assert!(a.boxes_laid_out >= 20, "{a:?}");
    assert!(a.display_lists >= 1, "{a:?}");
    assert!(
        a.display_items >= 20,
        "a background per row at least: {a:?}"
    );
    // The interpreter's and the collector's counts are Boa's, on only with the flag in the
    // environment when the process starts (read once): this test forces the engine's counts on
    // for its thread alone, so they read 0 here. `rustkit-js`'s `work_counters` and
    // `work_counters_gc` pin them, and the P4 determinism receipt reads them end to end.
    if std::env::var_os("RUSTKIT_VM_STATS").is_none() {
        assert_eq!((a.bytecode_ops, a.gc_allocations), (0, 0), "{a:?}");
    }
}

#[test]
fn with_the_counters_off_there_are_none() {
    // The test binary runs without RUSTKIT_WORK_COUNTERS, and this thread does not force them on.
    assert_eq!(
        std::env::var_os("RUSTKIT_WORK_COUNTERS"),
        None,
        "run without the flag"
    );
    if std::env::var_os("RUSTKIT_VM_STATS").is_none() {
        assert_eq!(work_counters(), None);
    }
}

/// A frame that builds 20,000 objects of its own.
const CHILD: &str = "<!doctype html><body><div id=c>child</div><script>\
    window.big = []; for (var i = 0; i < 20000; i++) window.big.push({ k: i });</script></body>";

/// Five frames, each loaded, then removed; `HOLD` is what the page keeps of each.
const FRAMES: &str = "<!doctype html><body><script>\
    var n = 0, kept = [];\
    function one() {\
      if (n === 5) { window.finished = true; return; }\
      n++;\
      var f = document.createElement('iframe');\
      f.onload = function () { HOLD; f.remove(); f = null; setTimeout(one, 0); };\
      f.src = '/child.html';\
      document.body.appendChild(f);\
    }\
    one();\
    </script></body>";

/// The final collection's live bytes after `page` loaded and removed its five frames.
fn final_live_bytes_after(page: &str) -> u64 {
    let server = serve_routes(vec![
        ("/", "text/html", page.to_string()),
        ("/child.html", "text/html", CHILD.to_string()),
    ]);
    let config = EngineConfig {
        nested_contexts: true,
        post_load_requests_live: true,
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let mut finished = false;
    for _ in 0..500 {
        rt.block_on(engine.pump_live(view, 20));
        if engine
            .execute_script(view, "window.finished === true")
            .unwrap()
            == "Boolean(true)"
        {
            finished = true;
            break;
        }
    }
    assert!(finished, "the page did not finish its frames");
    for _ in 0..3 {
        rt.block_on(engine.pump_live(view, 20));
    }
    // While the view lives, as a capture runs it.
    let live = work_counters_final_collection().expect("counting is on");
    drop(engine);
    live
}

/// The final collection is the leak detector the GC counters lacked (#1532 kept removed frames'
/// realms alive through an inline cache; #1558 freed realms a page had dropped): with the page
/// holding each removed frame's window, the five realms and their 20,000 objects each are still
/// alive at the end; with nothing held, they are freed and the live heap is smaller by at least
/// the objects they built.
#[test]
fn the_final_collection_counts_a_removed_frames_realm_only_while_something_keeps_it() {
    force_on_for_this_thread(true);
    let leaked = final_live_bytes_after(&FRAMES.replace("HOLD;", "kept.push(f.contentWindow);"));
    let freed = final_live_bytes_after(&FRAMES.replace("HOLD;", ""));
    force_on_for_this_thread(false);
    // (Equal live heaps for equal pages are the P4 receipt's, one process per capture: this
    // test's live loop turns on the wall clock.)
    // Five frames' 20,000 objects, each box at least 16 bytes.
    assert!(
        leaked >= freed + 5 * 20_000 * 16,
        "kept realms: {leaked} live bytes; dropped: {freed}"
    );
}
