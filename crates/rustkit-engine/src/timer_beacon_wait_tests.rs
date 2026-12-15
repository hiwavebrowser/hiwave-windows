//! LOAD-WAITS-ON-TIMER-BEACONS: a capture does not wait out a slow request
//! a timer of its horizon started.
//!
//! The load runs its timers on a virtual clock up to the horizon (5 s), then
//! answers what they asked of the network. It waited for each answer up to
//! the 30 s network cap, so a timer's beacon to an endpoint that answers
//! after 6 s added 6 s to the capture (fetch 6519 ms, fetch keepalive 6515,
//! XHR 6481 on develop 3ab89b6e, offline). lyft's Clarity and openai
//! beacons added ~10 s to its board load this way (#1495, #992/#993).
//!
//! The rule: a request a timer started at `t` ms of the horizon gets what is
//! left of the horizon, `horizon - t` ms, in real time. One still out then is
//! left unanswered, as it is in a browser when the horizon's frame is taken.
//! It is not failed, so the page's error path does not run in the capture. A
//! request answered in time is delivered as before.

use super::*;
use crate::error_page_script_tests::{engine, serve, text};
use std::time::{Duration, Instant};

/// How long `/slow` holds its answer.
const SLOW_MS: u64 = 6_000;

fn site(path: &str, _: &str) -> (u16, &'static str, Vec<(&'static str, &'static str)>, String) {
    match path {
        "/slow" => {
            std::thread::sleep(Duration::from_millis(SLOW_MS));
            (204, "text/plain", vec![], String::new())
        }
        "/quick" => {
            std::thread::sleep(Duration::from_millis(300));
            (200, "text/plain", vec![], "ok".into())
        }
        // A load script's request and the `load` handler's: both answered in
        // the load, as before, outside the timer horizon.
        "/script" => (
            200,
            "text/html",
            vec![],
            r#"<pre id="log"></pre><script>
function L(m) { document.getElementById('log').textContent += m + '|'; }
fetch('/slow', {method: 'POST', body: 'x'}).then(function () { L('slow answered'); }, function (e) { L('slow failed ' + e); });
</script>"#
                .into(),
        ),
        "/onload" => (
            200,
            "text/html",
            vec![],
            r#"<pre id="log"></pre><script>
function L(m) { document.getElementById('log').textContent += m + '|'; }
window.onload = function () {
  L('load fired');
  fetch('/slow', {method: 'POST', body: 'x'}).then(function () { L('slow answered'); }, function (e) { L('slow failed ' + e); });
};
</script>"#
                .into(),
        ),
        // `/fetch`, `/keepalive`, `/xhr`: one slow beacon each, from a timer
        // 1 s before the horizon's end; and the 100 ms timer's quick fetch.
        _ => {
            let beacon = match path {
                "/fetch" => "fetch('/slow', {method: 'POST', body: 'x'}).then(function () { L('slow answered'); }, function (e) { L('slow failed ' + e); });",
                "/keepalive" => "fetch('/slow', {method: 'POST', body: 'x', keepalive: true, mode: 'no-cors'}).then(function () { L('slow answered'); }, function (e) { L('slow failed ' + e); });",
                _ => "var x = new XMLHttpRequest(); x.open('POST', '/slow'); x.onload = function () { L('slow answered'); }; x.onerror = function () { L('slow failed'); }; x.send('x');",
            };
            (
                200,
                "text/html",
                vec![],
                format!(
                    r#"<pre id="log"></pre><script>
function L(m) {{ document.getElementById('log').textContent += m + '|'; }}
setTimeout(function () {{
  fetch('/quick').then(function (r) {{ return r.text(); }}).then(function (t) {{ L('quick ' + t); }});
}}, 100);
setTimeout(function () {{ L('beacon sent'); {beacon} }}, 4000);
</script>"#
                ),
            )
        }
    }
}

#[test]
fn a_capture_does_not_wait_out_a_slow_request_a_late_timer_started() {
    let server = serve(site);
    let mut slow = Vec::new();
    for page in ["/fetch", "/keepalive", "/xhr"] {
        let (mut engine, view, rt) = engine();
        assert_eq!(engine.config.timer_horizon_ms, 5_000);
        let started = Instant::now();
        rt.block_on(engine.load_url(view, server.url(page))).expect("load");
        let took = started.elapsed();
        let log = text(&mut engine, view, "document.getElementById('log').textContent");
        // The 100 ms timer's request, answered in 0.3 s, is delivered as before.
        assert!(log.contains("quick ok"), "{page}: the quick answer was not delivered: {log}");
        assert!(log.contains("beacon sent"), "{page}: the 4 s timer did not run: {log}");
        // What was left of the horizon is 1 s; waiting for the answer is 6 s.
        // Neither answered nor failed: the capture left it out.
        if took >= Duration::from_millis(3_500) || log.contains("slow") {
            slow.push(format!("{page} took {took:?}, log {log}"));
        }
    }
    assert!(slow.is_empty(), "a timer's slow beacon held the capture: {slow:?}");
}

/// The request the capture did not wait for goes on as live work: the live
/// loop that follows a load answers it, once, as it answers its own.
#[test]
fn the_request_past_the_horizon_is_answered_by_the_live_loop() {
    let server = serve(site);
    let (mut engine, view, rt) = engine();
    rt.block_on(engine.load_url(view, server.url("/fetch"))).expect("load");
    let started = Instant::now();
    let log = loop {
        rt.block_on(engine.pump_live(view, 16));
        let log = text(&mut engine, view, "document.getElementById('log').textContent");
        if log.contains("slow") {
            break log;
        }
        assert!(started.elapsed() < Duration::from_secs(15), "never answered: {log}");
        std::thread::sleep(Duration::from_millis(30));
    };
    assert!(log.contains("slow answered") && !log.contains("slow failed"), "{log}");
    assert_eq!(server.requests().iter().filter(|(target, _)| target == "/slow").count(), 1);
}

/// A load script's request is answered before the lifecycle events, outside
/// the timer horizon, and the load still waits for it (up to the network cap).
#[test]
fn a_load_script_request_is_still_waited_for() {
    let server = serve(site);
    let (mut engine, view, rt) = engine();
    let started = Instant::now();
    rt.block_on(engine.load_url(view, server.url("/script"))).expect("load");
    let took = started.elapsed();
    let log = text(&mut engine, view, "document.getElementById('log').textContent");
    assert!(log.contains("slow answered") && !log.contains("slow failed"), "{log}");
    assert!(took >= Duration::from_millis(SLOW_MS), "answered in {took:?}");
}

/// The `load` handler's request is answered by its lifecycle step's own pump,
/// before the timer horizon: in a capture every step's requests are, so only
/// the timers' requests reach the horizon's cut. The load waits for it.
#[test]
fn a_load_handler_request_is_still_waited_for() {
    let server = serve(site);
    let (mut engine, view, rt) = engine();
    let started = Instant::now();
    rt.block_on(engine.load_url(view, server.url("/onload"))).expect("load");
    let took = started.elapsed();
    let log = text(&mut engine, view, "document.getElementById('log').textContent");
    assert!(log.contains("load fired"), "{log}");
    assert!(log.contains("slow answered") && !log.contains("slow failed"), "{log}");
    assert!(took >= Duration::from_millis(SLOW_MS), "answered in {took:?}");
}
