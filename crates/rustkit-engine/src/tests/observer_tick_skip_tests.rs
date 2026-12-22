//! OBSERVER-TICK-SKIP: the observer tick skips its reads when nothing it reads changed, so
//! everything that moves a target without script touching the observer must still wake it:
//! CSS transitions and keyframe animations on `transform` and `top`, an iframe resized by
//! script, a target removed and put back at the same geometry. Expected logs are Chrome for
//! Testing 148.0.7778.216 (`obs_tx.mjs`, `obs_tx2.mjs`: IntersectionObserver
//! `true:1,false:0` for a moved-away target, `true:1,false:0,true:1` for remove and re-insert,
//! ResizeObserver heights `100,150` for an iframe resized by script). Run by
//! `cargo test -p rustkit-engine --lib --features headless observer_tick_skip_tests`
//! (batch gate stage 1).

use super::*;
use crate::script_net_tests::serve_routes;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

fn load(page: &str) -> (Engine, EngineViewId, crate::script_net_tests::Server) {
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt().block_on(engine.load_url(view, url)).expect("load_url");
    (engine, view, server)
}

fn read(engine: &mut Engine, view: EngineViewId, expr: &str) -> String {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string()
}

fn pump(engine: &mut Engine, view: EngineViewId, total: u64, step: u64) {
    let rt = rt();
    let mut t = 0;
    while t < total {
        rt.block_on(engine.pump_live(view, step));
        t += step;
    }
}

const BASE: &str = "body{margin:0;height:2000px}#t{position:absolute;left:0;top:0;width:100px;height:100px;\
background:red}";
const OBSERVE: &str = "<script>window.log=[];new IntersectionObserver(function(es){es.forEach(function(e){\
log.push(e.isIntersecting+':'+e.intersectionRatio)})}).observe(document.getElementById('t'));</script>";

/// The target moves out of the viewport by `change` (a class toggle) with no script reading
/// anything: the observer still reports it.
fn moved_away(style: &str, change: &str) -> String {
    let page = format!("<!doctype html><style>{BASE}{style}</style><div id=t></div>{OBSERVE}");
    let (mut engine, view, _server) = load(&page);
    pump(&mut engine, view, 100, 16);
    engine.execute_script(view, change).unwrap();
    pump(&mut engine, view, 700, 16);
    read(&mut engine, view, "log.join()")
}

#[test]
fn a_transform_transition_that_leaves_the_viewport_is_reported() {
    let style = "#t.go{transform:translateY(900px);transition:transform .3s linear}";
    assert_eq!(moved_away(style, "document.getElementById('t').className='go'"), "true:1,false:0");
}

#[test]
fn a_top_transition_that_leaves_the_viewport_is_reported() {
    let style = "#t.go{top:900px;transition:top .3s linear}";
    assert_eq!(moved_away(style, "document.getElementById('t').className='go'"), "true:1,false:0");
}

#[test]
fn a_keyframe_animation_that_leaves_the_viewport_is_reported() {
    let style = "@keyframes mv{to{transform:translateY(900px)}}#t.go{animation:mv .3s linear forwards}";
    assert_eq!(moved_away(style, "document.getElementById('t').className='go'"), "true:1,false:0");
}

#[test]
fn a_target_removed_and_put_back_at_the_same_place_reports_both_changes() {
    let page = format!("<!doctype html><style>{BASE}</style><div id=t></div>{OBSERVE}");
    let (mut engine, view, _server) = load(&page);
    pump(&mut engine, view, 100, 16);
    engine
        .execute_script(
            view,
            "var t=document.getElementById('t'),p=t.parentNode;p.removeChild(t);setTimeout(function(){p.appendChild(t)},100);",
        )
        .unwrap();
    pump(&mut engine, view, 500, 16);
    assert_eq!(read(&mut engine, view, "log.join()"), "true:1,false:0,true:1");
}

#[test]
fn an_iframe_resized_by_script_is_reported_to_a_resize_observer() {
    let page = format!(
        "<!doctype html><style>{BASE}</style><iframe id=t style='position:absolute;left:0;top:0;width:100px;\
height:100px'></iframe><script>window.ro=[];new ResizeObserver(function(es){{es.forEach(function(e){{\
ro.push(e.contentRect.height)}})}}).observe(document.getElementById('t'));</script>"
    );
    let (mut engine, view, _server) = load(&page);
    pump(&mut engine, view, 100, 16);
    engine.execute_script(view, "document.getElementById('t').style.height='150px'").unwrap();
    pump(&mut engine, view, 200, 16);
    assert_eq!(read(&mut engine, view, "ro.join()"), "100,150");
}

#[test]
fn an_idle_page_with_observers_reads_no_rectangles() {
    let page = format!(
        "<!doctype html><style>{BASE}</style><div id=t></div>{OBSERVE}<script>\
new ResizeObserver(function(){{}}).observe(document.getElementById('t'));</script>"
    );
    let (mut engine, view, _server) = load(&page);
    pump(&mut engine, view, 200, 16);
    engine
        .execute_script(
            view,
            "window.reads=0;var r0=Element.prototype.getBoundingClientRect;\
Element.prototype.getBoundingClientRect=function(){reads++;return r0.apply(this,arguments)};\
var c0=window.getComputedStyle;window.getComputedStyle=function(){reads++;return c0.apply(this,arguments)};1",
        )
        .unwrap();
    pump(&mut engine, view, 320, 16);
    assert_eq!(read(&mut engine, view, "reads"), "0", "nothing moved: no target is read");
}
