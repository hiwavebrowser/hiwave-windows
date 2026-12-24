//! LIVE-TURN-PANIC-RETIRE: a panic out of a live turn's timers retires the document's script. The context
//! may be left mid-call (a call frame pushed, the realm and recursion depth unrestored), so the turns
//! after it must not run script in it. The load paths stop at their own `poisoned`; before this, the
//! live turn only logged the panic and ran the next turn's timers in the same context.

use super::*;

const PAGE: &str = "<html><body><div id=t>t</div></body></html>";

fn view() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    engine.load_html(id, PAGE).expect("load_html");
    (engine, id)
}

fn read(engine: &mut Engine, id: EngineViewId, script: &str) -> String {
    let out = engine.execute_script(id, &format!("String({script})")).expect("script");
    out.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&out).to_string()
}

fn turns(engine: &mut Engine, id: EngineViewId, n: u64) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    for k in 0..n {
        rt.block_on(engine.pump_live(id, 16 * (k + 1)));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A timer slice that panics ends that view's script: the timers it held do not run on the next turns, and
/// the panic is in the script log as a load-time one is.
#[test]
fn a_panic_in_a_live_turns_timers_stops_the_timers_that_follow() {
    let (mut engine, id) = view();
    engine.execute_script(id, "window.__ran = []; setTimeout(function () { __ran.push('a'); }, 0); setTimeout(function () { __ran.push('b'); }, 0);").expect("timers");
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(true));
    turns(&mut engine, id, 6);
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(false));
    assert_eq!(peek(&engine, id, "__ran.join('')"), "String(\"\")", "no timer runs in a context a panic came out of");
    let log = engine.script_log(id).expect("view");
    assert!(
        log.iter().any(|r| matches!(r.outcome, ScriptOutcome::EngineFailed(EngineFailure::Panic))),
        "the panic is logged: {log:?}"
    );
}

/// Without a panic the same two timers run, so the test above is about the retire and not the setup.
#[test]
fn the_same_timers_run_when_nothing_panics() {
    let (mut engine, id) = view();
    engine.execute_script(id, "window.__ran = []; setTimeout(function () { __ran.push('a'); }, 0); setTimeout(function () { __ran.push('b'); }, 0);").expect("timers");
    turns(&mut engine, id, 6);
    assert_eq!(read(&mut engine, id, "__ran.join('')"), "ab");
}

/// What the page's own context says, read from the test (the engine's `execute_script` refuses a retired
/// view, which is the point of the tests below).
fn peek(engine: &Engine, id: EngineViewId, script: &str) -> String {
    let bindings = engine.views.get(&id).and_then(|v| v.doc.bindings.as_ref()).expect("bindings");
    match bindings.evaluate(script) {
        Ok(v) => format!("{v:?}"),
        Err(e) => format!("error: {e}"),
    }
}

const CLICK_PAGE: &str = "<html><body style='margin:0'><button id=b style='position:absolute;left:0;top:0;width:100px;height:40px' \
    onclick='window.__n = (window.__n || 0) + 1'>go</button></body></html>";

fn click_view() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    engine.load_html(id, CLICK_PAGE).expect("load_html");
    engine.render_view(id).expect("render");
    (engine, id)
}

fn retire(engine: &mut Engine, id: EngineViewId) {
    engine.execute_script(id, "setTimeout(function () {}, 0)").expect("timer");
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(true));
    turns(engine, id, 4);
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(false));
    assert!(engine.script_retired(id), "the panic retired the view");
}

/// `execute_script` on a retired view is refused and runs nothing.
#[test]
fn execute_script_on_a_retired_view_is_refused() {
    let (mut engine, id) = view();
    engine.execute_script(id, "window.__x = 'before'").expect("runs before");
    retire(&mut engine, id);
    let got = engine.execute_script(id, "window.__x = 'after'");
    assert!(got.is_err(), "refused: {got:?}");
    assert!(format!("{got:?}").contains("panicked"), "says why: {got:?}");
    assert!(peek(&engine, id, "window.__x").contains("before"), "nothing ran: {}", peek(&engine, id, "window.__x"));
}

/// A click on a retired view reaches no listener. The control: the same click before the panic runs it.
#[test]
fn a_click_on_a_retired_view_runs_no_listener() {
    let (mut engine, id) = click_view();
    engine.click_at_point(id, 10.0, 10.0);
    assert!(peek(&engine, id, "String(window.__n)").contains('1'), "the control click ran its listener: {}", peek(&engine, id, "String(window.__n)"));
    retire(&mut engine, id);
    engine.click_at_point(id, 10.0, 10.0);
    assert!(peek(&engine, id, "String(window.__n)").contains('1'), "a retired view's listener did not run again: {}", peek(&engine, id, "String(window.__n)"));
}

/// A panic in a script `load_html` runs (the load paths' `poisoned`) retires the view too: one flag.
#[test]
fn a_panic_in_a_html_load_script_retires_the_view() {
    let page = "<html><body><script>window.__ran = 1;</script></body></html>";
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    timer_turn_tests_hook::PANIC_LOAD_SCRIPT.with(|n| n.set(true));
    engine.load_html(id, page).expect("load_html");
    timer_turn_tests_hook::PANIC_LOAD_SCRIPT.with(|n| n.set(false));
    assert!(engine.script_retired(id), "a load that panicked is retired");
    assert!(engine.execute_script(id, "1").is_err());

    let mut control = Engine::new(EngineConfig::default()).expect("engine");
    let cid = control.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    control.load_html(cid, page).expect("load_html");
    assert!(!control.script_retired(cid), "a load that did not panic is not");
    assert_eq!(read(&mut control, cid, "window.__ran"), "1");
}

/// The same for a panic in the timer horizon of a `load_url` load (`run_page_scripts_with`).
#[test]
fn a_panic_in_a_loads_timer_horizon_retires_the_view() {
    use crate::script_net_tests::serve_routes;
    let server = serve_routes(vec![(
        "/",
        "text/html",
        "<html><body><script>setTimeout(function () { window.__ran = 1; }, 0);</script></body></html>".to_string(),
    )]);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(true));
    rt.block_on(engine.load_url(id, url.clone())).expect("load_url");
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(false));
    assert!(engine.script_retired(id), "a load whose timers panicked is retired");

    let mut control = Engine::new(EngineConfig::default()).expect("engine");
    let cid = control.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    rt.block_on(control.load_url(cid, url)).expect("load_url");
    assert!(!control.script_retired(cid));
    assert_eq!(read(&mut control, cid, "window.__ran"), "1");
}

// ---- the sites that caught a panic, logged it and ran script on (R2 of #1949) ----

use crate::script_net_tests::{serve_routes, Server};

type Rt = tokio::runtime::Runtime;

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn served(page: &str, extra: Vec<(&'static str, &'static str, String)>) -> (Engine, EngineViewId, Server, Rt) {
    let mut routes = vec![("/", "text/html", page.to_string())];
    routes.extend(extra);
    let server = serve_routes(routes);
    let mut engine = Engine::new(EngineConfig { post_load_requests_live: true, ..EngineConfig::default() }).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    (engine, id, server, rt)
}

fn pump_ms(rt: &Rt, engine: &mut Engine, id: EngineViewId, ms: u64) {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(ms) {
        rt.block_on(engine.pump_live(id, start.elapsed().as_millis() as u64));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn panic_at(name: &'static str, on: bool) {
    timer_turn_tests_hook::PANIC_AT.with(|n| *n.borrow_mut() = on.then_some(name));
}

/// A retired view is dead until a fresh runtime is installed: a navigation gives the new page working
/// timers and clicks. (The flag is cleared only after the new bindings are in place; a runtime that fails
/// to build returns before that line, so the panicked bindings are not revived.)
#[test]
fn navigating_a_retired_view_gives_the_new_page_working_script() {
    let (mut engine, id) = click_view();
    retire(&mut engine, id);
    let page2 = "<html><body style='margin:0'><button id=b style='position:absolute;left:0;top:0;width:100px;height:40px' \
        onclick='window.__n = (window.__n || 0) + 1'>go</button><script>setTimeout(function () { window.__t = 1; }, 0);</script></body></html>";
    engine.load_html(id, page2).expect("load_html");
    assert!(!engine.script_retired(id), "the new document's runtime is not retired");
    engine.render_view(id).expect("render");
    turns(&mut engine, id, 4);
    engine.click_at_point(id, 10.0, 10.0);
    assert!(peek(&engine, id, "String(window.__t)").contains('1'), "the new page's timer ran: {}", peek(&engine, id, "String(window.__t)"));
    assert!(peek(&engine, id, "String(window.__n)").contains('1'), "the new page's click ran: {}", peek(&engine, id, "String(window.__n)"));
}

/// The next response delivered in the same turn does not run its handler after the first one's panic.
#[test]
fn a_panic_delivering_a_response_retires_the_view_and_the_next_response_waits() {
    let page = "<html><body><script>window.__n = 0;</script></body></html>";
    let (mut engine, id, _s, rt) = served(page, vec![("/d", "text/plain", "d".into()), ("/e", "text/plain", "e".into())]);
    engine
        .execute_script(id, "fetch('/d').then(function () { __n++; }); fetch('/e').then(function () { __n++; });")
        .expect("fetches");
    panic_at("deliver", true);
    pump_ms(&rt, &mut engine, id, 600);
    panic_at("deliver", false);
    assert!(engine.script_retired(id), "the panic retired the view");
    assert!(peek(&engine, id, "String(window.__n)").contains('0'), "no handler ran after it: {}", peek(&engine, id, "String(window.__n)"));
}

/// Control for the above: the same two fetches without a panic run both handlers.
#[test]
fn the_same_two_responses_are_handled_when_nothing_panics() {
    let page = "<html><body><script>window.__n = 0;</script></body></html>";
    let (mut engine, id, _s, rt) = served(page, vec![("/d", "text/plain", "d".into()), ("/e", "text/plain", "e".into())]);
    engine
        .execute_script(id, "fetch('/d').then(function () { __n++; }); fetch('/e').then(function () { __n++; });")
        .expect("fetches");
    pump_ms(&rt, &mut engine, id, 600);
    assert!(!engine.script_retired(id));
    assert!(peek(&engine, id, "String(window.__n)").contains('2'), "{}", peek(&engine, id, "String(window.__n)"));
}

/// A dynamic `import()` whose module arrives on a live turn: a panic supplying it retires the view.
#[test]
fn a_panic_supplying_a_module_retires_the_view() {
    let page = "<html><body><script>window.__m = 0;</script></body></html>";
    let m = ("/m.js", "text/javascript", "export const v = 7;".to_string());
    let (mut engine, id, _s, rt) = served(page, vec![m]);
    engine.execute_script(id, "import('/m.js').then(function (x) { window.__m = x.v; });").expect("import");
    panic_at("module", true);
    pump_ms(&rt, &mut engine, id, 600);
    panic_at("module", false);
    assert!(engine.script_retired(id), "the panic retired the view");
    assert!(peek(&engine, id, "String(window.__m)").contains('0'), "{}", peek(&engine, id, "String(window.__m)"));
}

#[test]
fn the_same_module_is_supplied_when_nothing_panics() {
    let page = "<html><body><script>window.__m = 0;</script></body></html>";
    let m = ("/m.js", "text/javascript", "export const v = 7;".to_string());
    let (mut engine, id, _s, rt) = served(page, vec![m]);
    engine.execute_script(id, "import('/m.js').then(function (x) { window.__m = x.v; });").expect("import");
    pump_ms(&rt, &mut engine, id, 600);
    assert!(!engine.script_retired(id));
    assert!(peek(&engine, id, "String(window.__m)").contains('7'), "{}", peek(&engine, id, "String(window.__m)"));
}

/// A live image load listener that panics retires the view.
#[test]
fn a_panic_in_a_live_image_event_retires_the_view() {
    let page = "<html><body><script>window.__img = 0;</script></body></html>";
    let (mut engine, id, _s, rt) = served(page, vec![]);
    let make = format!("var i = new Image(); i.onload = function () {{ window.__img++; }}; i.src = '{PNG}'; document.body.appendChild(i);");
    engine.execute_script(id, &make).expect("image");
    panic_at("image", true);
    pump_ms(&rt, &mut engine, id, 600);
    panic_at("image", false);
    assert!(engine.script_retired(id), "the panic retired the view");
}

#[test]
fn the_same_image_fires_load_when_nothing_panics() {
    let page = "<html><body><script>window.__img = 0;</script></body></html>";
    let (mut engine, id, _s, rt) = served(page, vec![]);
    let make = format!("var i = new Image(); i.onload = function () {{ window.__img++; }}; i.src = '{PNG}'; document.body.appendChild(i);");
    engine.execute_script(id, &make).expect("image");
    pump_ms(&rt, &mut engine, id, 600);
    assert!(!engine.script_retired(id));
    assert!(peek(&engine, id, "String(window.__img)").contains('1'), "{}", peek(&engine, id, "String(window.__img)"));
}

/// A panic in a yielded load's `load` listener retires the view and ends the load (the tail is dropped).
#[test]
fn a_panic_in_a_yielded_loads_tail_retires_the_view_and_ends_the_load() {
    // `/held...` answers after 300 ms (the test server's rule), so the inserted script is still out when
    // the load yields.
    let page = "<html><body><script>var s = document.createElement('script'); s.src = '/held-a.js'; document.head.appendChild(s);</script></body></html>";
    let server = serve_routes(vec![("/", "text/html", page.to_string()), ("/held-a.js", "text/javascript", "window.__a = 1;".to_string())]);
    let mut engine = Engine::new(EngineConfig { post_load_requests_live: true, ..EngineConfig::default() }).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let yielded = rt.block_on(engine.load_url_yielding(id, url)).expect("yielding load");
    assert_eq!(yielded, LoadYield::Yielded, "the load yields with the script still out");
    panic_at("tail_load", true);
    let start = std::time::Instant::now();
    while engine.views[&id].load_tail.is_some() || engine.views[&id].navigation.is_loading() {
        if start.elapsed() > std::time::Duration::from_secs(10) {
            break;
        }
        rt.block_on(engine.pump_live(id, start.elapsed().as_millis() as u64));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic_at("tail_load", false);
    assert!(engine.script_retired(id), "the panic retired the view");
    assert!(engine.views[&id].load_tail.is_none(), "the tail is gone");
    assert!(!engine.views[&id].navigation.is_loading(), "the load ended");
}

/// A frame shares its parent's runtime: a panic that retires one retires both.
#[test]
fn retiring_a_page_retires_its_frames_too() {
    let page = "<html><body><iframe src='/child.html' width=100 height=50></iframe></body></html>";
    let child = ("/child.html", "text/html", "<html><body><div id=c>c</div></body></html>".to_string());
    let server = serve_routes(vec![("/", "text/html", page.to_string()), child]);
    let mut engine = Engine::new(EngineConfig { nested_contexts: true, post_load_requests_live: true, ..EngineConfig::default() }).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    let start = std::time::Instant::now();
    while engine.views[&id].frames.is_empty() && start.elapsed() < std::time::Duration::from_secs(5) {
        rt.block_on(engine.pump_live(id, start.elapsed().as_millis() as u64));
    }
    let frame = engine.views[&id].frames.values().next().map(|f| f.view).expect("the page has a frame view");
    assert!(!engine.script_retired(frame));
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(true));
    engine.execute_script(id, "setTimeout(function () {}, 0)").expect("timer");
    turns(&mut engine, id, 4);
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(false));
    assert!(engine.script_retired(id), "the page is retired");
    assert!(engine.script_retired(frame), "its frame is too");
}

/// A view retired while its load tail is still open (here by hand, as another panic would) does not hang in
/// the loading state: the next turn drops the tail and the load ends.
#[test]
fn a_view_retired_mid_load_tail_still_finishes_loading() {
    let page = "<html><body><script>var s = document.createElement('script'); s.src = '/held-a.js'; document.head.appendChild(s);</script></body></html>";
    let server = serve_routes(vec![("/", "text/html", page.to_string()), ("/held-a.js", "text/javascript", "window.__a = 1;".to_string())]);
    let mut engine = Engine::new(EngineConfig { post_load_requests_live: true, ..EngineConfig::default() }).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    assert_eq!(rt.block_on(engine.load_url_yielding(id, url)).expect("yielding load"), LoadYield::Yielded);
    assert!(engine.views[&id].load_tail.is_some(), "the tail is open");
    engine.retire_script(id);
    let start = std::time::Instant::now();
    while engine.views[&id].load_tail.is_some() || engine.views[&id].navigation.is_loading() {
        if start.elapsed() > std::time::Duration::from_secs(10) {
            break;
        }
        rt.block_on(engine.pump_live(id, start.elapsed().as_millis() as u64));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(engine.views[&id].load_tail.is_none(), "the tail is gone");
    assert!(!engine.views[&id].navigation.is_loading(), "the load ended");
}

/// `live_bindings()` itself: the page's context, until the flag is set; the field is untouched.
#[test]
fn live_bindings_is_none_once_retired_and_the_field_is_left_alone() {
    let (mut engine, id) = view();
    assert!(engine.views[&id].doc.live_bindings().is_some());
    engine.retire_script(id);
    assert!(engine.views[&id].doc.live_bindings().is_none(), "retired: no script context");
    assert!(engine.views[&id].doc.bindings.is_some(), "the bindings are kept (the DOM and layout stay)");
}

fn frame_page() -> (Engine, EngineViewId, EngineViewId, Rt, Server) {
    let page = "<html><body><iframe src='/child.html' width=100 height=50></iframe></body></html>";
    let child = ("/child.html", "text/html", "<html><body><div id=c>c</div></body></html>".to_string());
    let server = serve_routes(vec![("/", "text/html", page.to_string()), child]);
    let mut engine = Engine::new(EngineConfig { nested_contexts: true, post_load_requests_live: true, ..EngineConfig::default() }).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt.block_on(engine.load_url(id, url)).expect("load_url");
    let start = std::time::Instant::now();
    while engine.views[&id].frames.is_empty() && start.elapsed() < std::time::Duration::from_secs(5) {
        rt.block_on(engine.pump_live(id, start.elapsed().as_millis() as u64));
    }
    let frame = engine.views[&id].frames.values().next().map(|f| f.view).expect("the page has a frame view");
    (engine, id, frame, rt, server)
}

/// The old page's frame views stay in the tab's list until `drive_frames` clears them. A retired page that
/// had a frame, navigated: the stale (retired) frame must not retire the new page, and the new page's
/// script runs.
#[test]
fn navigating_a_retired_page_that_had_a_frame_leaves_the_new_page_running() {
    let (mut engine, id, _frame, _rt, _server) = frame_page();
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(true));
    engine.execute_script(id, "setTimeout(function () {}, 0)").expect("timer");
    turns(&mut engine, id, 4);
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(false));
    assert!(engine.script_retired(id), "the page is retired");
    engine
        .load_html(id, "<html><body><script>setTimeout(function () { window.__t = 1; }, 0);</script></body></html>")
        .expect("load_html");
    assert!(!engine.script_retired(id), "the new document's runtime is not retired");
    turns(&mut engine, id, 6);
    assert!(!engine.script_retired(id), "the stale frame did not retire the new page");
    assert!(peek(&engine, id, "String(window.__t)").contains('1'), "the new page's timer ran: {}", peek(&engine, id, "String(window.__t)"));
}

/// A panic in a frame's own turn retires its page at once, not at the next pump: an input event into the
/// page between the two must not run script in the panicked runtime.
#[test]
fn a_panic_in_a_frames_turn_retires_the_page_before_the_next_pump() {
    let (mut engine, id, frame, rt, _server) = frame_page();
    assert!(!engine.script_retired(id));
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(true));
    rt.block_on(engine.pump_live_on(frame, 16, false));
    timer_turn_tests_hook::PANIC_NEXT.with(|n| n.set(false));
    assert!(engine.script_retired(frame), "the frame is retired");
    assert!(engine.script_retired(id), "and its page, now");
}
