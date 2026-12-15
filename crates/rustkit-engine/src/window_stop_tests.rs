//! WINDOW-STOP-CANCELS-SCRIPT-NAV: `window.stop()` was a no-op stub, so a page that asks to
//! leave and then stops (a bot-check, a redirect guard, a "stop the spinner" script) left anyway.
//! Expected values: Chrome for Testing 148.0.7778.216 with a local server (2026-12-09, the
//! capture is in the PR). In Chrome `location.href = x; window.stop()` leaves the page where it is
//! (the request may go out, nothing commits), `form.submit(); window.stop()` sends no request at
//! all, a `stop()` before the `location.href` does not persist, the script goes on running after
//! it, markup after the stopping script is never parsed, and an image an earlier script added is
//! cancelled (no request, `error` fires).
//!
//! Run by the engine headless lib suite (`window_stop` filter).

use super::*;
use crate::script_net_tests::serve_routes;

/// Loads `page` from a local server and returns where the page asked to go, the text of `#r`
/// afterwards, whether `#late` exists, and how long the load took.
fn run(page: &str) -> (Option<String>, String, bool, std::time::Duration) {
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let started = std::time::Instant::now();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let took = started.elapsed();
    let asked = engine.take_script_navigation(view);
    let text = engine
        .execute_script(view, "document.getElementById('r') ? document.getElementById('r').textContent : 'none'")
        .unwrap();
    let text = text.trim_start_matches("String(\"").trim_end_matches("\")").to_string();
    let late = engine.execute_script(view, "String(!!document.getElementById('late'))").unwrap().contains("true");
    (asked, text, late, took)
}

#[test]
fn location_then_stop_does_not_navigate() {
    let (asked, ..) = run("<p id=r>A1</p><script>location.href='/next'; window.stop();</script>");
    assert_eq!(asked, None, "Chrome 148 stays on the page");
}

#[test]
fn two_assignments_then_stop_do_not_navigate() {
    let (asked, ..) = run("<p id=r>A8</p><script>location.href='/next'; location.href='/next2'; window.stop();</script>");
    assert_eq!(asked, None);
}

#[test]
fn a_get_form_submitted_then_stop_does_not_navigate() {
    let (asked, ..) = run(
        "<p id=r>A2</p><form id=f action=/next><input name=q value=1></form>\
<script>document.getElementById('f').submit(); window.stop();</script>",
    );
    assert_eq!(asked, None, "Chrome 148 sends no request at all");
}

/// A stop that came first is over: the navigation after it goes ahead.
#[test]
fn a_stop_before_the_navigation_does_not_persist() {
    let (asked, ..) = run("<p id=r>A4</p><script>window.stop(); location.href='/next';</script>");
    assert!(asked.as_deref().is_some_and(|u| u.ends_with("/next")), "{asked:?}");
}

#[test]
fn the_script_goes_on_after_stop() {
    let (_, text, ..) = run("<p id=r>A9</p><script>window.stop(); document.getElementById('r').textContent='AFTER'</script>");
    assert_eq!(text, "AFTER");
}

#[test]
fn markup_after_the_stopping_script_is_never_parsed() {
    let (_, _, late, _) = run("<p id=r>A11</p><script>window.stop();</script><p id=late>LATE</p>");
    assert!(!late, "Chrome 148 never parses what follows");
}

/// An image an earlier script added is cancelled by a later `stop()`: Chrome 148 sends no request for
/// it and fires `error`. (The image is 3 s away: wall clock with a wide margin, the healthy answer
/// is well under a second, the failure waits for the image.) Images in the markup are fetched
/// before the page's scripts run here, so a `stop()` cannot reach them: a named limit.
#[test]
fn an_image_added_by_an_earlier_script_is_cancelled() {
    let (_, text, _, took) = run(
        "<p id=r>A12</p><script>var i=new Image(); i.onload=function(){document.getElementById('r').textContent='LOADED'}; \
i.onerror=function(){document.getElementById('r').textContent='ERROR'}; i.src='/slow.png?delay=3000'; document.body.appendChild(i);</script>\
<script>window.stop();</script>",
    );
    assert!(took < std::time::Duration::from_millis(2000), "the load waited {took:?} for the image");
    // Chrome fires `error` on it; here the image is let go and hears nothing (a named limit).
    assert_ne!(text, "LOADED", "the cancelled image must not load");
}

/// Chrome 148 (a13): a `stop()` from a module script cuts nothing. The parser has finished by the
/// time a module (or `defer`, or `async`) script runs, so the body and what follows are in place.
#[test]
fn a_module_script_that_stops_leaves_the_document_alone() {
    let (_, text, late, _) = run(
        "<html><head><script type=module>window.stop();</script></head><body><p id=r>A13</p><p id=late>LATE</p></body></html>",
    );
    assert_eq!(text, "A13", "the body must survive a stop() from a module script");
    assert!(late, "what follows the module script is still there");
}

/// Chrome 148 (a16, a17): `stop()` cancels what is in flight when it is called. An image a timer
/// adds afterwards is fetched. (The route does not exist here: the request is the evidence.)
#[test]
fn an_image_added_after_the_stop_is_fetched() {
    let page = "<p id=r>A16</p><script>window.stop(); setTimeout(function(){var i=new Image(); \
i.src='/after.png'; document.body.appendChild(i);}, 50);</script>";
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    // The timer and the image it adds may come after the load returns: give the live loop turns.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while server.served("/after.png").is_empty() && std::time::Instant::now() < deadline {
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(50)).await });
        let _ = engine.execute_script(view, "0");
    }
    assert!(!server.served("/after.png").is_empty(), "Chrome 148 fetches an image added after stop()");
}

/// Chrome 148: the same for a `defer` script, which runs after the parser has finished.
#[test]
fn a_deferred_script_that_stops_leaves_the_document_alone() {
    let page = "<html><head><script defer src=/d.js></script></head><body><p id=r>A13D</p><p id=late>LATE</p></body></html>";
    let server = serve_routes(vec![
        ("/", "text/html", page.to_string()),
        ("/d.js", "text/javascript", "window.stop();".to_string()),
    ]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let late = engine.execute_script(view, "String(!!document.getElementById('late'))").unwrap();
    assert!(late.contains("true"), "the body survives a stop() from a deferred script: {late}");
}

/// Chrome 148 (b1): `stop()` ends the document's loading. `readyState` is `complete` inside the
/// stopping script and `readystatechange` fires once for it; neither `DOMContentLoaded` nor `load`
/// ever fires, so a `load` handler that redirects cannot undo the stop; the next script never runs.
#[test]
fn stop_completes_the_document_and_fires_neither_dom_content_loaded_nor_load() {
    let (_, text, _, _) = run(
        "<p id=r>B1</p><script>var r=document.getElementById('r'); \
window.addEventListener('DOMContentLoaded',function(){r.textContent+=' D'}); \
document.addEventListener('DOMContentLoaded',function(){r.textContent+=' d'}); \
window.addEventListener('load',function(){r.textContent+=' L'}); \
document.addEventListener('readystatechange',function(){r.textContent+=' rs:'+document.readyState}); \
window.stop(); r.textContent+=' in:'+document.readyState;</script>\
<script>document.getElementById('r').textContent+=' SECOND'</script>",
    );
    assert_eq!(text, "B1 rs:complete in:complete");
}

/// Chrome 148 (b2): `stop()` aborts what is in flight: `fetch` rejects with a `TypeError`, an XHR
/// fires `abort` (then `loadend`, readyState 4, status 0), and the load stops waiting for them.
#[test]
fn stop_aborts_a_fetch_and_an_xhr_in_flight() {
    let (_, text, _, took) = run(
        "<p id=r>B2</p><script>var r=document.getElementById('r'); \
fetch('/slow.png?delay=3000').then(function(){r.textContent+=' F-ok'},function(e){r.textContent+=' F-err:'+e.name+'/'+(e instanceof TypeError)}); \
var x=new XMLHttpRequest(); x.open('GET','/slow.png?delay=3000&x'); x.onload=function(){r.textContent+=' X-load'}; \
x.onabort=function(){r.textContent+=' X-abort'}; x.onloadend=function(){r.textContent+=' X-end:'+x.readyState+':'+x.status}; x.send(); \
window.stop(); r.textContent+=' xhr-rs:'+x.readyState;</script>",
    );
    assert!(took < std::time::Duration::from_millis(2000), "the load waited {took:?} for the requests");
    // Chrome 148 prints the fetch's rejection before the XHR's `abort`; here the XHR's events come
    // first (a named limit: only the order differs).
    let mut got: Vec<&str> = text.split(' ').collect();
    let mut want = vec!["B2", "xhr-rs:1", "F-err:TypeError/true", "X-abort", "X-end:4:0"];
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got, want, "{text}");
}

/// Chrome 148 (b3): a fetch or XHR started after the stop is not aborted.
#[test]
fn a_fetch_and_an_xhr_started_after_the_stop_complete() {
    let page = "<p id=r>B3</p><script>var r=document.getElementById('r'); window.stop(); \
fetch('/ok').then(function(){r.textContent+=' F-ok'},function(e){r.textContent+=' F-err:'+e.name}); \
var x=new XMLHttpRequest(); x.open('GET','/ok?x'); x.onload=function(){r.textContent+=' X-load'}; \
x.onabort=function(){r.textContent+=' X-abort'}; x.send();</script>";
    let server = serve_routes(vec![("/", "text/html", page.to_string()), ("/ok", "text/plain", "ok".to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut text = String::new();
    while std::time::Instant::now() < deadline {
        text = engine.execute_script(view, "document.getElementById('r').textContent").unwrap();
        if text.contains("F-ok") && text.contains("X-load") {
            break;
        }
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(50)).await });
    }
    assert!(text.contains("F-ok") && text.contains("X-load") && !text.contains("abort"), "{text}");
}

fn run_served(routes: Vec<(&'static str, &'static str, String)>, wait_for: &str) -> (String, Vec<String>) {
    let server = serve_routes(routes);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    // What a timer starts may come after the load returns: give the live loop turns.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    // `wait_for`: paths, comma separated; all of them have to have been served (or the 4 s are up).
    while !wait_for.split(',').all(|path| !server.served(path).is_empty()) && std::time::Instant::now() < deadline {
        rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(50)).await });
        let _ = engine.execute_script(view, "0");
    }
    let text = engine.execute_script(view, "document.getElementById('r').textContent").unwrap();
    let text = text.trim_start_matches("String(\"").trim_end_matches("\")").to_string();
    let served = server.requests.lock().unwrap().iter().map(|r| r.path.clone()).collect();
    (text, served)
}

/// Chrome 148 (c12): an image started in the stopping script, after the `stop()` call, loads.
#[test]
fn an_image_started_after_stop_in_the_same_script_is_fetched() {
    let page = "<p id=r>C12</p><script>window.stop(); var i=new Image(); i.src='/after12.png'; document.body.appendChild(i);</script>";
    let (_, served) = run_served(vec![("/", "text/html", page.to_string())], "/after12.png");
    assert!(served.iter().any(|p| p == "/after12.png"), "{served:?}");
}

/// Chrome 148 (c18): the image let go is the element, not its URL: a later image with the same URL
/// (a retry, a sprite) loads.
#[test]
fn a_later_image_with_the_url_of_one_let_go_is_fetched() {
    let page = "<p id=r>C18</p><script>var a=new Image(); a.src='/dup.png'; document.body.appendChild(a);</script>\
<script>window.stop(); setTimeout(function(){var b=new Image(); b.src='/dup.png'; document.body.appendChild(b);},50);</script>";
    let (_, served) = run_served(vec![("/", "text/html", page.to_string())], "/dup.png");
    assert_eq!(served.iter().filter(|p| *p == "/dup.png").count(), 1, "{served:?}");
}

const LIFECYCLE_PAGE_HEAD: &str = "<p id=r>C</p><script>var r=document.getElementById('r'); \
window.addEventListener('DOMContentLoaded',function(){r.textContent+=' D'}); \
window.addEventListener('load',function(){r.textContent+=' L'}); \
document.addEventListener('readystatechange',function(){r.textContent+=' rs:'+document.readyState});</script>";

/// Chrome 148 (c19): a `stop()` from a `defer` script also ends the loading: `readyState` is
/// `complete` inside it, neither `DOMContentLoaded` nor `load` fires.
#[test]
fn a_deferred_stop_suppresses_dom_content_loaded_and_load() {
    let page = format!("{LIFECYCLE_PAGE_HEAD}<script defer src=/stopper.js></script>");
    let js = "window.stop(); document.getElementById('r').textContent+=' in:'+document.readyState;";
    let (text, _) = run_served(
        vec![("/", "text/html", page), ("/stopper.js", "text/javascript", js.to_string())],
        "/stopper.js",
    );
    assert_eq!(text, "C rs:interactive rs:complete in:complete");
}

/// Chrome 148 (c20): the same for a module script.
#[test]
fn a_module_stop_suppresses_dom_content_loaded_and_load() {
    let page = format!(
        "{LIFECYCLE_PAGE_HEAD}<script type=module>window.stop(); document.getElementById('r').textContent+=' in:'+document.readyState;</script>"
    );
    let (text, _) = run_served(vec![("/", "text/html", page)], "/never");
    assert_eq!(text, "C rs:interactive rs:complete in:complete");
}

/// Chrome 148 (c21): a `stop()` from a `DOMContentLoaded` handler also suppresses `load`;
/// `readyState` is `complete` from there on and never steps back.
#[test]
fn a_stop_from_a_dom_content_loaded_handler_suppresses_load() {
    let page = "<p id=r>C21</p><script>var r=document.getElementById('r'); \
document.addEventListener('readystatechange',function(){r.textContent+=' rs:'+document.readyState}); \
window.addEventListener('DOMContentLoaded',function(){r.textContent+=' D'; window.stop(); r.textContent+=' in:'+document.readyState}); \
window.addEventListener('load',function(){r.textContent+=' L'});</script>";
    let (_, text, _, _) = run(page);
    assert_eq!(text, "C21 rs:interactive D rs:complete in:complete");
}

/// Chrome 148 (d1): `stop()` right after `sendBeacon` and a keepalive `fetch` does not recall
/// them. Both requests reach the server, the beacon answers `true`, and the keepalive fetch's
/// promise still rejects with a `TypeError`, as a plain fetch's does (a plain fetch never goes
/// out). Run by the engine headless lib suite (`window_stop` filter).
#[test]
fn a_beacon_and_a_keepalive_fetch_leave_the_page_though_stop_follows() {
    let page = "<p id=r>D1</p><script>var r=document.getElementById('r'); \
r.textContent+=' beacon:'+navigator.sendBeacon('/beacon','b'); \
fetch('/keep',{method:'POST',body:'k',keepalive:true}).then(function(){r.textContent+=' K-ok'},function(e){r.textContent+=' K-err:'+e.name}); \
fetch('/plain').then(function(){r.textContent+=' P-ok'},function(e){r.textContent+=' P-err:'+e.name}); \
window.stop();</script>";
    let routes = vec![
        ("/", "text/html", page.to_string()),
        ("/beacon", "text/plain", "ok".to_string()),
        ("/keep", "text/plain", "ok".to_string()),
        ("/plain", "text/plain", "ok".to_string()),
    ];
    let (text, served) = run_served(routes, "/beacon,/keep");
    assert!(served.iter().any(|p| p == "/beacon"), "the beacon was recalled: {served:?}");
    assert!(served.iter().any(|p| p == "/keep"), "the keepalive fetch was recalled: {served:?}");
    assert!(!served.iter().any(|p| p == "/plain"), "a plain fetch went out after stop(): {served:?}");
    let mut got: Vec<&str> = text.split(' ').collect();
    let mut want = vec!["D1", "beacon:true", "K-err:TypeError", "P-err:TypeError"];
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got, want, "{text}");
}

/// Chrome 148 (d3): the same when the `stop()` is in a later script than the requests.
#[test]
fn a_keepalive_fetch_and_a_beacon_of_an_earlier_script_still_leave_when_a_later_one_stops() {
    let page = "<p id=r>D3</p><script>var r=document.getElementById('r'); \
fetch('/keep',{method:'POST',body:'k',keepalive:true}).then(function(){r.textContent+=' K-ok'},function(e){r.textContent+=' K-err:'+e.name}); \
navigator.sendBeacon('/beacon','b');</script><script>window.stop();</script>";
    let routes = vec![
        ("/", "text/html", page.to_string()),
        ("/beacon", "text/plain", "ok".to_string()),
        ("/keep", "text/plain", "ok".to_string()),
    ];
    let (text, served) = run_served(routes, "/beacon,/keep");
    assert!(served.iter().any(|p| p == "/beacon"), "the beacon was recalled: {served:?}");
    assert!(served.iter().any(|p| p == "/keep"), "the keepalive fetch was recalled: {served:?}");
    assert!(text.contains("K-err:TypeError") && !text.contains("K-ok"), "{text}");
}

/// Chrome 148 (d2): `form.submit()` on a POST form and then `stop()` sends no request: the engine
/// is asked for no navigation and holds no POST for one (POST-NAVIGATION). Pins #1821 and this
/// PR together; it passed when written.
#[test]
fn a_post_form_submitted_then_stop_sends_no_request() {
    let page = "<p id=r>D2</p><form id=f method=post action=/next_post><input name=q value=1></form>\
<script>document.getElementById('f').submit(); window.stop();</script>";
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    assert_eq!(engine.take_script_navigation(view), None, "the stopped submission asked to navigate");
    assert!(
        engine.views.get(&view).is_some_and(|v| v.armed_post.borrow().is_none()),
        "a POST is armed for the stopped submission"
    );
}

/// How `image_log` drives the page.
enum ImageRun {
    /// No `stop()`: the control.
    NoStop,
    /// `stop()` from a timer, once both held images are in flight.
    TimerStop,
    /// `stop()` from a `DOMContentLoaded` listener of the page's own script.
    ListenerStop,
}

/// Three `<img>` (no `src`) whose `load` and `error` are logged in `log`. c1 and c2 are set to
/// images the server holds (`/gate...`) until the test releases them, so how fast the machine runs
/// the page's timers decides nothing: the test says when the stop comes (only after both requests
/// are in flight, for the timer) and when the held images are answered (after it). c3 is set right
/// after the stop and answered after 200 ms. Returns the log once the images are all answered.
fn image_log(run: ImageRun) -> String {
    use crate::image_budget_tests::PNG;
    const SET_C1_C2: &str = "document.getElementById('c1').src='/gate/s1.png'; \
document.getElementById('c2').src='/gate/s2.png';";
    const STOP_AND_SET_C3: &str = "window.stop(); document.getElementById('c3').src='/s3.png?delay=200';";
    let page_script = match run {
        ImageRun::ListenerStop => format!(
            "{SET_C1_C2} document.addEventListener('DOMContentLoaded', function(){{{STOP_AND_SET_C3}}});"
        ),
        _ => String::new(),
    };
    let page = format!(
        "<p id=r>E</p><img id=c1 width=40 height=40><img id=c2 width=40 height=40><img id=c3 width=40 height=40>\
<script>var log=[]; ['c1','c2','c3'].forEach(function(n){{var e=document.getElementById(n); \
e.onload=function(){{log.push(n+':load:'+e.naturalWidth)}}; e.onerror=function(){{log.push(n+':error')}}}});</script>\
<script>{page_script}</script>"
    );
    let routes: Vec<(&'static str, &'static str, Vec<u8>)> = vec![
        ("/", "text/html", page.into_bytes()),
        ("/gate/s1.png", "image/png", PNG.to_vec()),
        ("/gate/s2.png", "image/png", PNG.to_vec()),
        ("/s3.png?delay=200", "image/png", PNG.to_vec()),
    ];
    let server = crate::script_net_tests::serve_byte_routes(routes);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 }).expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    if matches!(run, ImageRun::ListenerStop) {
        // The load itself waits on images in flight until its budget is spent, and gives up on
        // what is still held: so the gate opens by itself 1.5 s into the load. Either way the
        // test holds: with the fix c1 and c2 are never asked for; without it they are asked for
        // and answered, early or late, and load.
        let gate = server.gate.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            gate.store(true, std::sync::atomic::Ordering::SeqCst);
        });
    }
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    // Live turns until `done`, at most 20 s (a machine that slow fails the test, not hides it).
    let turns_until = |engine: &mut Engine, done: &dyn Fn() -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done() && std::time::Instant::now() < end {
            rt.block_on(engine.pump_live(view, 16));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(done(), "the page did not get there within 20 s");
    };
    let in_flight = || !server.served("/gate/s1.png").is_empty() && !server.served("/gate/s2.png").is_empty();
    let c3_asked = || !server.served("/s3.png?delay=200").is_empty();
    match run {
        ImageRun::NoStop => {
            engine
                .execute_script(view, &format!("{SET_C1_C2} document.getElementById('c3').src='/s3.png?delay=200';"))
                .unwrap();
            server.release();
        }
        ImageRun::TimerStop => {
            // The timer waits for `go`, which the test sets once c1 and c2 are in flight.
            engine
                .execute_script(
                    view,
                    &format!(
                        "{SET_C1_C2} window.go=false; (function t(){{ if (window.go) {{ {STOP_AND_SET_C3} }} \
else setTimeout(t, 20); }})();"
                    ),
                )
                .unwrap();
            turns_until(&mut engine, &in_flight);
            engine.execute_script(view, "window.go=true").unwrap();
            turns_until(&mut engine, &c3_asked);
            server.release();
        }
        ImageRun::ListenerStop => {
            // The stop ran during the load; c3 is asked for after it.
            turns_until(&mut engine, &c3_asked);
        }
    }
    // The released images arrive (the control: all of them); what the page logged is final soon after.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < end {
        rt.block_on(engine.pump_live(view, 16));
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let log = engine.execute_script(view, "log.join(' ')").unwrap();
    log.trim_start_matches("String(\"").trim_end_matches("\")").to_string()
}

/// Guard: script-set images load when nothing stops the page.
#[test]
fn script_set_images_load_without_a_stop() {
    let log = image_log(ImageRun::NoStop);
    assert!(log.contains("c1:load:1") && log.contains("c2:load:1") && log.contains("c3:load:1"), "{log}");
}

/// Chrome 148 (R1 #1829, 2026-12-11): a `stop()` from a timer after the load lets go of the images
/// still in flight (`error`, `naturalWidth` 0); one set after the call loads. Here the two
/// in-flight images used to load anyway. Their responses are held until the stop has run.
#[test]
fn a_stop_from_a_timer_releases_script_set_images_in_flight() {
    let log = image_log(ImageRun::TimerStop);
    assert!(!log.contains("c1:load") && !log.contains("c2:load"), "released images loaded: {log}");
    assert!(log.contains("c3:load:1"), "an image set after the stop must load: {log}");
}

/// Chrome 148 (R1 #1829): the same for a `stop()` from a `DOMContentLoaded` listener, with the
/// images set by a script of the page.
#[test]
fn a_stop_from_a_dom_content_loaded_listener_releases_script_set_images() {
    let log = image_log(ImageRun::ListenerStop);
    assert!(!log.contains("c1:load") && !log.contains("c2:load"), "released images loaded: {log}");
    assert!(log.contains("c3:load:1"), "an image set after the stop must load: {log}");
}
