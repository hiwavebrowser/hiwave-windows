//! REALM-LEAK-FIX: a removed iframe's document is freed by the next
//! collection (MEM-SPEEDO, docs/diagnostics/2026-11-30/mem_speedo/).
//!
//! Speedometer runs each workload in a frame and removes it after. Its
//! headless run kept every workload's frame alive to the end: on Windows and
//! Linux, 20 of 20 dropped frame realms were still reachable after one
//! iteration (~1.2 GB of heap an iteration, never returned; ~10.5 GB on
//! Linux after the default ten iterations). Two roots held each frame's
//! realm (the Boa root shape's prototype-transition cache, and the
//! bindings' `SHARED.eventProtos`); with either alone, nothing was freed.
//!
//! The probe is the frame's `Document`, the same one `navigation_release_tests`
//! uses: the realm's natives hold the frame's DOM host, which holds it.
//!
//! The module is behind `feature = "headless"`: run it with
//! `cargo test -p rustkit-engine --lib --features headless` (CI and the
//! batch gate).

use super::*;
use crate::script_net_tests::serve_routes;
use std::collections::HashMap;
use std::rc::Weak;

const CHILD: &str = "<!doctype html><body><div id=c>child</div>\
<script>var heard = 0; document.getElementById('c').addEventListener('ping', function () { heard++; });\
document.getElementById('c').dispatchEvent(new Event('ping')); window.big = new Array(10000).fill({ k: 1 });</script></body>";

/// Load `page`, turn it until `window.finished`, and return the engine, the
/// view and a weak handle to every frame document that existed along the way.
fn run(page: &str) -> (Engine, EngineViewId, Vec<Weak<Document>>) {
    let server = serve_routes(vec![("/", "text/html", page.to_string()), ("/child.html", "text/html", CHILD.to_string())]);
    let config = EngineConfig { nested_contexts: true, post_load_requests_live: true, ..EngineConfig::default() };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let mut seen: HashMap<*const Document, Weak<Document>> = HashMap::new();
    let mut finished = false;
    for _ in 0..500 {
        rt.block_on(engine.pump_live(view, 20));
        for (id, v) in &engine.views {
            if *id == view {
                continue;
            }
            if let Some(doc) = v.document.as_ref() {
                seen.entry(Rc::as_ptr(doc)).or_insert_with(|| Rc::downgrade(doc));
            }
        }
        if engine.execute_script(view, "window.finished === true").unwrap() == "Boolean(true)" {
            finished = true;
            break;
        }
    }
    assert!(finished, "the page did not finish its frames");
    for _ in 0..3 {
        rt.block_on(engine.pump_live(view, 20));
    }
    drop(server);
    (engine, view, seen.into_values().collect())
}

/// Five frames, each loaded, then removed; `HOLD` is what the page keeps.
const LOOP: &str = "<!doctype html><body><script>
var n = 0, kept = [];
function one() {
  if (n === 5) { window.finished = true; return; }
  n++;
  var f = document.createElement('iframe');
  f.onload = function () { HOLD; f.remove(); f = null; setTimeout(one, 0); };
  f.src = '/child.html';
  document.body.appendChild(f);
}
one();
</script></body>";

#[test]
fn a_removed_frames_document_is_released() {
    let (engine, view, docs) = run(&LOOP.replace("HOLD;", ""));
    assert_eq!(docs.len(), 5, "five frame documents were made");
    boa_gc::force_collect();
    boa_gc::force_collect();
    let live = docs.iter().filter(|d| d.strong_count() > 0).count();
    assert_eq!(live, 0, "{live} of 5 removed frames' documents are still held after a collection");
    // The page itself is untouched.
    assert_eq!(engine.views.get(&view).map(|v| v.frames.len()), Some(0));
}

/// What a page keeps, it keeps: a removed frame's document the page still
/// holds stays readable after a collection (Chrome 148: the element text,
/// `child`, read from a removed frame's kept document; see the PR).
#[test]
fn a_removed_frames_document_the_page_holds_stays_readable() {
    let (mut engine, view, docs) = run(&LOOP.replace("HOLD;", "kept.push(f.contentDocument);"));
    boa_gc::force_collect();
    boa_gc::force_collect();
    let live = docs.iter().filter(|d| d.strong_count() > 0).count();
    assert_eq!(live, 5, "a document the page holds was freed");
    assert_eq!(
        engine.execute_script(view, "kept.map(function (d) { return d.getElementById('c').textContent; }).join()").unwrap(),
        r#"String("child,child,child,child,child")"#
    );
}
