//! The script budget counts JavaScript execution only. A network wait has
//! its own cap: it never arms the watchdog, never refuses a host call, and
//! a script whose body arrived still runs. Pending async work is not
//! rejected when the page-script phase ends.

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

struct Server {
    port: u16,
}

impl Server {
    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://127.0.0.1:{}{path}", self.port)).unwrap()
    }
}

/// `routes` are `(path, delay, content-type, body)`. Anything else is a 404.
/// Each connection is its own thread, so the delays overlap.
fn serve(routes: Vec<(&'static str, Duration, &'static str, String)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let routes = std::sync::Arc::new(routes);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut buf = [0u8; 2048];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&request);
                let path = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/");
                let (status, content_type, body) =
                    match routes.iter().find(|(p, _, _, _)| *p == path) {
                        Some((_, delay, content_type, body)) => {
                            if !delay.is_zero() {
                                std::thread::sleep(*delay);
                            }
                            ("200 OK", *content_type, body.clone())
                        }
                        None => ("404 Not Found", "text/plain", String::new()),
                    };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    Server { port }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn load(config: EngineConfig, server: &Server) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 300,
            height: 200,
        })
        .expect("view");
    runtime()
        .block_on(engine.load_url(view, server.url("/")))
        .expect("load");
    (engine, view)
}

fn config(budget_ms: u64) -> EngineConfig {
    EngineConfig {
        script_budget_ms: budget_ms,
        interrupt_scripts_at_budget: true,
        ..EngineConfig::default()
    }
}

/// An inserted script that arrives after 8s, then does 50ms of JavaScript,
/// still runs and its element hears `load`. The wait is not the budget.
#[test]
fn an_inserted_script_that_arrives_after_8s_still_runs_and_fires_load() {
    let server = serve(vec![
        (
            "/",
            Duration::ZERO,
            "text/html",
            r#"<p>x</p><script>var heard = [];
var s = document.createElement('script'); s.src = '/slow.js';
s.onload = function () { heard.push('load'); };
s.onerror = function () { heard.push('error'); };
document.head.appendChild(s);</script>"#
                .into(),
        ),
        (
            "/slow.js",
            Duration::from_millis(8_100),
            "text/javascript",
            "var t = Date.now(); while (Date.now() - t < 50) {} window.slowRan = true;".into(),
        ),
    ]);
    let (mut engine, view) = load(config(1_000), &server);
    assert_eq!(
        engine
            .execute_script(view, "String(window.slowRan) + ' ' + heard.join()")
            .unwrap(),
        r#"String("true load")"#
    );
    let log = engine.script_log(view).unwrap();
    let record = log
        .iter()
        .find(|r| r.source.ends_with("/slow.js"))
        .expect("inserted script");
    assert_eq!(record.outcome, ScriptOutcome::Ran, "{log:#?}");
    assert!(
        record.elapsed_ms < 2_000,
        "the network wait was charged as script time: {} ms",
        record.elapsed_ms
    );
    assert!(
        log.iter().all(|r| r.outcome != ScriptOutcome::OverBudget),
        "{log:#?}"
    );
}

/// Fast scripts behind slow responses: every one runs. A wall clock on the
/// fetches would spend the budget before the last of them started.
#[test]
fn fast_scripts_behind_slow_responses_all_run() {
    let body = "window.ran = (window.ran || 0) + 1;".to_string();
    let delay = Duration::from_millis(1_500);
    let server = serve(vec![
        (
            "/",
            Duration::ZERO,
            "text/html",
            r#"<html><head>
<script src="/a.js"></script>
<script src="/b.js"></script>
<script src="/c.js"></script>
<script src="/d.js"></script>
</head><body>hi</body></html>"#
                .into(),
        ),
        ("/a.js", delay, "text/javascript", body.clone()),
        ("/b.js", delay, "text/javascript", body.clone()),
        ("/c.js", delay, "text/javascript", body.clone()),
        ("/d.js", delay, "text/javascript", body),
    ]);
    let (mut engine, view) = load(config(1_000), &server);
    assert_eq!(
        engine.execute_script(view, "window.ran").unwrap(),
        "Number(4.0)"
    );
    let log = engine.script_log(view).unwrap();
    assert!(
        log.iter().all(|r| r.outcome == ScriptOutcome::Ran),
        "{log:#?}"
    );
    assert_eq!(log.len(), 4, "{log:#?}");
}

/// An async function that awaits a fetch is still pending when the script
/// that started it returns. The page-script phase ending must not reject
/// it: the rejection used to surface as "async function was interrupted"
/// because the phase was one armed turn.
#[test]
fn a_pending_async_fetch_survives_the_page_script_phase() {
    let server = serve(vec![
        (
            "/",
            Duration::ZERO,
            "text/html",
            r#"<html><body><script>
window.canary = 'pending';
window.canaryMsg = '';
async function STICKY_CANARY() {
  try {
    var response = await fetch('/slow');
    window.canary = 'ok ' + response.status;
  } catch (e) {
    window.canary = 'err';
    window.canaryMsg = String(e);
  }
}
STICKY_CANARY();
</script></body></html>"#
                .into(),
        ),
        (
            "/slow",
            Duration::from_millis(800),
            "text/plain",
            "ok".into(),
        ),
    ]);
    let (mut engine, view) = load(config(200), &server);
    assert_eq!(
        engine
            .execute_script(view, "window.canary + '|' + window.canaryMsg")
            .unwrap(),
        r#"String("ok 200|")"#,
        "{:#?}",
        engine.script_log(view)
    );
    let log = engine.script_log(view).unwrap();
    let inline = log
        .iter()
        .find(|r| r.source.starts_with("inline"))
        .expect("inline script");
    assert_eq!(inline.outcome, ScriptOutcome::Ran, "{log:#?}");
    assert!(
        inline.elapsed_ms < 500,
        "the fetch wait was charged to the script that started it: {} ms",
        inline.elapsed_ms
    );
    let rendered = format!("{log:#?}");
    assert!(!rendered.contains("interrupted"), "{rendered}");
}

/// The passing test above delivers the fetch while the budget still has
/// time. Live reddit spends that budget on other scripts, and the canary's
/// fetch comes back as the page-script phase is ending: one microsecond
/// left. Delivering into that turn either never resumes the async function
/// (it stays `pending`, so the feed stays empty) or resumes it under a
/// watchdog that stops it at once ("async function was interrupted").
/// The answer has to wait for a later turn. A resize after that is the
/// live-turn arm (`arm_live_turn`).
#[test]
fn a_fetch_delivered_as_the_budget_runs_out_is_not_interrupted() {
    let server = serve(vec![
        (
            "/",
            Duration::ZERO,
            "text/html",
            r#"<html><body><script>
window.canary = 'pending';
window.canaryMsg = '';
async function STICKY_CANARY() {
  try {
    var response = await fetch('/slow');
    window.canary = 'ok ' + response.status;
  } catch (e) {
    window.canary = 'err';
    window.canaryMsg = String(e);
  }
}
STICKY_CANARY();
</script></body></html>"#
                .into(),
        ),
        (
            "/slow",
            Duration::from_millis(40),
            "text/plain",
            "ok".into(),
        ),
    ]);
    // At the network step the inline script has finished and the budget
    // has one microsecond left: the live page, whose other scripts used
    // the budget, not the test above.
    nav_cancel::LOAD_PHASE_HOOK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(|phase| {
            if phase == "network" {
                test_leave_script_budget(Duration::from_micros(1));
            }
        }));
    });
    struct ClearPhase;
    impl Drop for ClearPhase {
        fn drop(&mut self) {
            nav_cancel::LOAD_PHASE_HOOK.with(|hook| *hook.borrow_mut() = None);
        }
    }
    let _clear = ClearPhase;
    let (mut engine, view) = load(config(200), &server);
    let after_load = engine
        .execute_script(view, "window.canary + '|' + window.canaryMsg")
        .unwrap();
    runtime().block_on(engine.pump_live(view, 1_000));
    let _ = engine.resize_view(
        view,
        Bounds {
            x: 0,
            y: 0,
            width: 320,
            height: 240,
        },
    );
    runtime().block_on(engine.pump_live(view, 0));
    let after_turn = engine
        .execute_script(view, "window.canary + '|' + window.canaryMsg")
        .unwrap();
    let log = format!("{:#?}", engine.script_log(view));
    assert!(
        !after_load.contains("interrupted") && !after_turn.contains("interrupted") && !log.contains("interrupted"),
        "load={after_load}\nturn={after_turn}\n{log}"
    );
    assert!(
        after_turn.contains("ok 200"),
        "the fetch should arrive on a turn that still has time\nload={after_load}\nturn={after_turn}\n{log}"
    );
}

/// Three external bundles arrive at staggered times. An earlier script's
/// async function awaits a promise the last bundle resolves, and a
/// reaction handler runs after that resume. The last bundle then burns
/// what is left of the load budget. The drain that resumes the async
/// function must not reject it: a grace turn whose host deadline was
/// already past used to, and the page logged "async function was
/// interrupted" with no `vm.check_interrupt` line.
#[test]
fn a_later_bundle_resolves_a_pending_async_without_an_interrupt() {
    let server = serve(vec![
        (
            "/",
            Duration::ZERO,
            "text/html",
            r#"<html><body><script>
window.canary = 'pending';
window.canaryMsg = '';
window.reaction = 'none';
window.reactionMsg = '';
window.saw = '';
window.gate = new Promise(function (resolve) { window.release = resolve; });
async function STICKY_CANARY() {
  try {
    await window.gate;
    document.createElement('span');
    window.canary = 'ok';
  } catch (e) {
    window.canary = 'err';
    window.canaryMsg = String(e);
  }
}
STICKY_CANARY();
window.gate.then(function () {
  try {
    document.createElement('div');
    window.reaction = 'ran';
  } catch (e) {
    window.reaction = 'err';
    window.reactionMsg = String(e);
  }
});
</script>
<script src="/a.js"></script>
<script src="/b.js"></script>
<script src="/c.js"></script>
</body></html>"#
                .into(),
        ),
        (
            "/a.js",
            Duration::from_millis(40),
            "text/javascript",
            "window.saw += 'a';".into(),
        ),
        (
            "/b.js",
            Duration::from_millis(90),
            "text/javascript",
            "window.saw += 'b';".into(),
        ),
        (
            "/c.js",
            Duration::from_millis(140),
            "text/javascript",
            r#"window.saw += 'c';
window.release();
var t = Date.now();
while (Date.now() - t < 40) {}
document.createElement('burn');"#
                .into(),
        ),
    ]);
    // The earlier scripts have the whole budget. The resolving bundle
    // starts with a few milliseconds, then spins past them, so its
    // microtask drain is the one that used to run under a spent deadline.
    nav_cancel::LOAD_PHASE_HOOK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(|phase| {
            if phase == "script:3" {
                test_leave_script_budget(Duration::from_millis(5));
            }
        }));
    });
    struct ClearPhase;
    impl Drop for ClearPhase {
        fn drop(&mut self) {
            nav_cancel::LOAD_PHASE_HOOK.with(|hook| *hook.borrow_mut() = None);
        }
    }
    let _clear = ClearPhase;
    let (mut engine, view) = load(config(2_000), &server);
    let got = engine
        .execute_script(
            view,
            "window.saw + '|' + window.canary + '|' + window.canaryMsg + '|' + window.reaction + '|' + window.reactionMsg",
        )
        .unwrap();
    let log = format!("{:#?}", engine.script_log(view));
    assert!(
        !got.contains("interrupted") && !log.contains("interrupted"),
        "got={got}\n{log}"
    );
    assert!(
        got.starts_with("String(\"abc|ok||ran|"),
        "the later bundle should resume the async function and its reaction\n{got}\n{log}"
    );
}

/// The app's config: the load budget paces, the live stop stops
/// (`EngineConfig::live_script_stop_ms`, what `webview_rustkit` sets).
fn app_config(budget_ms: u64, stop_ms: u64) -> EngineConfig {
    EngineConfig {
        live_script_stop_ms: Some(stop_ms),
        ..config(budget_ms)
    }
}

/// Load budget fix B (owner, 2026-12-02; reddit's "async function was
/// interrupted", #2358): the load budget decides only whether a callback
/// starts. An async function resumed by a timer with 1 ms of the budget
/// left runs its body to the end. Develop stopped it 1 ms in, past its own
/// `try`/`catch`, and rejected it for good ("async function was
/// interrupted"); with exactly 0 left it got the 50 ms stop grace and ran.
#[test]
fn an_async_function_resumed_as_the_load_budget_runs_out_finishes() {
    let server = serve(vec![(
        "/",
        Duration::ZERO,
        "text/html",
        r#"<html><body><script>
window.canary = 'pending';
async function A() {
  try {
    await new Promise(function (r) { setTimeout(r, 0); });
    var t = Date.now();
    while (Date.now() - t < 10) { document.createElement('i'); }
    window.canary = 'ok';
  } catch (e) {
    window.canary = 'err ' + e;
  }
}
A().catch(function (e) { window.canary = 'rejected ' + e; });
</script></body></html>"#
            .into(),
    )]);
    nav_cancel::LOAD_PHASE_HOOK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(|phase| {
            if phase == "network" {
                test_leave_script_budget(Duration::from_millis(1));
            }
        }));
    });
    struct ClearPhase;
    impl Drop for ClearPhase {
        fn drop(&mut self) {
            nav_cancel::LOAD_PHASE_HOOK.with(|hook| *hook.borrow_mut() = None);
        }
    }
    let _clear = ClearPhase;
    let (mut engine, view) = load(app_config(5_000, LIVE_SCRIPT_STOP_MS), &server);
    runtime().block_on(engine.pump_live(view, 1_000));
    let got = engine.execute_script(view, "window.canary").unwrap();
    let log = format!("{:#?}", engine.script_log(view));
    assert!(got.contains("ok"), "got={got}\n{log}");
}

/// Load budget fix B: a load-phase script that runs past the budget is not
/// stopped mid-body, and a `load` listener that never ends is still stopped,
/// at the live stop (30 s in the app; 400 ms here) and no sooner. The CNN
/// case (#720): a listener spinning after the budget is gone must not hold
/// the window's thread for good.
#[test]
fn a_load_script_runs_past_the_budget_and_a_spinning_listener_stops_at_the_live_stop() {
    let server = serve(vec![(
        "/",
        Duration::ZERO,
        "text/html",
        r#"<html><body><script>
window.canary = 'pending';
window.addEventListener('load', function () { while (true) {} });
var t = Date.now();
while (Date.now() - t < 150) { document.createElement('i'); }
window.canary = 'done';
</script></body></html>"#
            .into(),
    )]);
    let started = std::time::Instant::now();
    let (mut engine, view) = load(app_config(50, 400), &server);
    let took = started.elapsed();
    let got = engine.execute_script(view, "window.canary").unwrap();
    let records = engine.script_log(view).unwrap_or_default().to_vec();
    let log = format!("{records:#?}");
    assert!(got.contains("done"), "the first script should run past the 50 ms budget\ngot={got}\n{log}");
    let stopped: Vec<_> = records
        .iter()
        .filter(|r| matches!(r.outcome, ScriptOutcome::OverBudget))
        .collect();
    assert_eq!(stopped.len(), 1, "only the spinning listener is stopped\n{log}");
    assert!(
        stopped[0].elapsed_ms >= 300,
        "the listener is stopped at the live stop (400 ms), not the budget or the 50 ms grace\n{log}"
    );
    // The load ended (it returned). Wall time only bounds a hang: run beside the other budget and
    // live-turn tests on Windows, the same load took 25 to 38 s on e9019e02's code as well, waiting
    // outside its scripts (rule 7: wall-clock bounds carry margin).
    assert!(took < Duration::from_secs(120), "the load ended: {took:?}\n{log}");
}

/// Load budget fix B, R1 (#1612): the live stop is paid once per load. After
/// one execution of a load is stopped, the load's later lifecycle steps get
/// the 50 ms stop grace, not another live stop each; otherwise a page with a
/// spinning `DOMContentLoaded` and a spinning `load` listener holds its load
/// for twice the stop (in the app, 60 s instead of 30).
#[test]
fn after_a_load_execution_is_stopped_the_later_lifecycle_steps_get_the_grace() {
    let server = serve(vec![(
        "/",
        Duration::ZERO,
        "text/html",
        r#"<html><body><script>
document.addEventListener('DOMContentLoaded', function () { while (true) {} });
window.addEventListener('load', function () { while (true) {} });
</script></body></html>"#
            .into(),
    )]);
    let (engine, view) = load(app_config(50, 2_000), &server);
    let records = engine.script_log(view).unwrap_or_default().to_vec();
    let log = format!("{records:#?}");
    let stopped: Vec<_> = records
        .iter()
        .filter(|r| matches!(r.outcome, ScriptOutcome::OverBudget))
        .collect();
    assert_eq!(stopped.len(), 2, "both spinning listeners are stopped\n{log}");
    assert!(stopped[0].elapsed_ms >= 1_500, "the first is stopped at the live stop (2 s)\n{log}");
    assert!(
        stopped[1].elapsed_ms < 1_000,
        "the second gets the 50 ms grace, not another live stop\n{log}"
    );
}

/// A spin with no loop statement and no host call (nested `forEach`
/// callbacks): neither the loop-iteration limit nor the host deadline can end
/// it, only the watchdog's stop.
const CALLBACK_SPIN: &str =
    "var row = new Array(100000).fill(0); row.forEach(function () { row.forEach(function () {}); });";

/// #1612 R1 (Prometheus's parallel app run, Atlas #2406 item 2): any forced
/// end of a load execution is the load's one stop. A load script ended by the
/// loop-iteration limit, not the watchdog, used to leave the load's later
/// steps the full live stop each: here a spinning `load` listener ran the
/// whole 2 s stop. It gets the 50 ms grace.
#[test]
fn a_load_script_the_loop_limit_ends_is_the_load_s_one_stop() {
    let page = format!(
        "<html><body><script>window.addEventListener('load', function () {{ {CALLBACK_SPIN} }});</script>\
         <script>while (true) {{}}</script></body></html>"
    );
    let server = serve(vec![("/", Duration::ZERO, "text/html", page)]);
    let config = EngineConfig {
        script_loop_iteration_limit: 100_000,
        ..app_config(50, 2_000)
    };
    let (engine, view) = load(config, &server);
    let records = engine.script_log(view).unwrap_or_default().to_vec();
    let log = format!("{records:#?}");
    assert!(
        records.iter().any(|r| r.source == "inline#2" && matches!(&r.outcome, ScriptOutcome::Threw(m) if m.contains("iteration loops"))),
        "the bare loop should end at the loop-iteration limit\n{log}"
    );
    let listener = records
        .iter()
        .find(|r| r.source == "event:load")
        .unwrap_or_else(|| panic!("no record for the load listener\n{log}"));
    assert!(matches!(listener.outcome, ScriptOutcome::OverBudget), "{log}");
    assert!(listener.elapsed_ms < 1_000, "the listener gets the 50 ms grace, not the 2 s stop\n{log}");
}

/// #1612 R1 (Atlas #2401 item 1): the load's one stop is the view's, not the
/// thread's. View B's load yields (its inserted script is still arriving);
/// view A's load on the same thread is then stopped; B's `load` listener, run
/// in its load's tail, still gets the full live stop. Keyed by thread, B
/// inherited A's stop and got the 50 ms grace.
#[test]
fn a_stopped_load_on_one_view_does_not_cut_another_view_s_load() {
    let server_b = serve(vec![
        (
            "/",
            Duration::ZERO,
            "text/html",
            format!(
                "<html><body><script>window.addEventListener('load', function () {{ {CALLBACK_SPIN} }});\
                 var s = document.createElement('script'); s.src = '/slow.js'; document.body.appendChild(s);\
                 </script></body></html>"
            ),
        ),
        ("/slow.js", Duration::from_millis(300), "text/javascript", "window.slow = 1;".into()),
    ]);
    let server_a = serve(vec![(
        "/",
        Duration::ZERO,
        "text/html",
        format!("<html><body><script>window.addEventListener('load', function () {{ {CALLBACK_SPIN} }});</script></body></html>"),
    )]);
    let mut engine = Engine::new(app_config(50, 2_000)).expect("engine");
    let bounds = Bounds { x: 0, y: 0, width: 300, height: 200 };
    let view_a = engine.create_headless_view(bounds).expect("view a");
    let view_b = engine.create_headless_view(bounds).expect("view b");
    let rt = runtime();
    let yielded = rt.block_on(engine.load_url_yielding(view_b, server_b.url("/"))).expect("load b");
    assert!(matches!(yielded, LoadYield::Yielded), "B's load should yield to its inserted script");
    rt.block_on(engine.load_url(view_a, server_a.url("/"))).expect("load a");
    let a_log = format!("{:#?}", engine.script_log(view_a));
    assert!(a_log.contains("OverBudget"), "A's listener should be stopped\n{a_log}");
    let started = std::time::Instant::now();
    let b_listener = loop {
        rt.block_on(engine.pump_live(view_b, 50));
        let found = engine
            .script_log(view_b)
            .unwrap_or_default()
            .iter()
            .find(|r| r.source == "event:load")
            .map(|r| (r.elapsed_ms, r.outcome.clone()));
        if let Some(found) = found {
            break found;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "B's load never fired");
        std::thread::sleep(Duration::from_millis(20));
    };
    let b_log = format!("{:#?}", engine.script_log(view_b));
    // The tail records its stopped step as the error that unwound it, not as OverBudget: the
    // time it was given is the claim.
    let _ = b_listener.1;
    assert!(b_listener.0 >= 1_500, "B's listener gets the live stop (2 s), not A's grace\n{b_log}");
}

/// #1612, the rule for a budget spent with no stop (Atlas #2406 item 3,
/// Prometheus's nit): the load budget decides only whether a NEW script
/// starts. Scripts that spend it and end on their own leave the load's
/// lifecycle steps the full live stop: a 300 ms `load` listener after a
/// 150 ms script on a 50 ms budget runs to its end. (Develop gave it the
/// 50 ms grace once the budget was at zero.)
#[test]
fn a_budget_spent_without_a_stop_leaves_the_lifecycle_steps_the_live_stop() {
    let server = serve(vec![(
        "/",
        Duration::ZERO,
        "text/html",
        r#"<html><body><script>
window.held = 'no';
window.addEventListener('load', function () { var t = Date.now(); while (Date.now() - t < 300) {} window.held = 'yes'; });
var t = Date.now();
while (Date.now() - t < 150) {}
</script></body></html>"#
            .into(),
    )]);
    let (mut engine, view) = load(app_config(50, 2_000), &server);
    let got = engine.execute_script(view, "window.held").unwrap();
    let log = format!("{:#?}", engine.script_log(view));
    assert!(got.contains("yes"), "the load listener runs to its end\ngot={got}\n{log}");
    assert!(!log.contains("OverBudget"), "{log}");
}

/// What an inserted-script pump logs for an error its bridge raised (`Pump::threw`: a net response's
/// continuation, a timer, a `load` listener), as the load's forced-end bookkeeping sees it. #2410 nit 1.
fn forced_end_marked_by_pump_error(message: &str) -> bool {
    const VIEW: u64 = 424_242;
    SCRIPT_JS.with(|js| js.load_view.set(VIEW));
    forget_load_stop(EngineViewId(VIEW));
    let inspector = Arc::new(Inspector::new(&InspectorConfig::default()));
    let pump = script_net::Pump { threw: vec![message.to_string()], ..Default::default() };
    let mut log = Vec::new();
    Engine::absorb_inserted_pump(&mut log, &inspector, pump, &script_net::InsertedScripts::new());
    assert_eq!(log.len(), 1, "the error is logged once: {log:?}");
    let marked = LOAD_STOPPED.with(|stopped| stopped.borrow().contains(&VIEW));
    forget_load_stop(EngineViewId(VIEW));
    SCRIPT_JS.with(|js| js.load_view.set(0));
    marked
}

/// #2410 nit 1: an inserted script's pump routed the errors its bridge raised straight into the log,
/// past `log_script`, so a loop-iteration or recursion limit that ended a continuation there was never
/// the load's one stop, and the load's later steps got a whole live stop again.
#[test]
fn a_limit_that_ends_an_inserted_script_continuation_is_the_load_s_one_stop() {
    assert!(forced_end_marked_by_pump_error(
        "RuntimeLimitError: reached the maximum number of iteration loops"
    ));
    assert!(forced_end_marked_by_pump_error(
        "RuntimeLimitError: reached the maximum number of recursive calls"
    ));
}

/// #2410 nit 2, decided: the microtask job cap ends a drain by force, as the loop and recursion limits
/// end a script, so it is the load's one stop. Its two messages (the iteration limit and the total).
#[test]
fn the_microtask_job_cap_is_a_forced_end_of_the_load() {
    assert!(forced_end_marked_by_pump_error(
        "Job queue iteration limit (10000) exceeded (runaway promise/microtask recursion)"
    ));
    assert!(forced_end_marked_by_pump_error("Job queue total job limit (100000) exceeded"));
}

/// The control: an ordinary exception is not a forced end.
#[test]
fn an_ordinary_error_from_an_inserted_script_continuation_is_not_a_forced_end() {
    assert!(!forced_end_marked_by_pump_error("TypeError: x is not a function"));
}

/// #1648 R1 nit 1: the yielded load tail's `load` and timer steps logged their errors with a raw
/// `log.push`, past `log_script`. Both now go through `log_step_threw`, so a limit or the job cap that
/// ends such a step is the load's one stop, as it is in the blocking load. (No end-to-end page test: a
/// listener's limit error did not surface as a step error on a driven yielded tail; the log held only the
/// timers record. The helper is the shared route and the call sites use it.)
#[test]
fn a_yielded_tail_step_error_goes_through_log_script() {
    const VIEW: u64 = 424_243;
    for (message, stop) in [
        ("RuntimeLimitError: reached the maximum number of iteration loops", true),
        ("RuntimeLimitError: reached the maximum number of recursive calls", true),
        ("Job queue total job limit (100000) exceeded", true),
        ("TypeError: x is not a function", false),
    ] {
        SCRIPT_JS.with(|js| js.load_view.set(VIEW));
        forget_load_stop(EngineViewId(VIEW));
        let inspector = Inspector::new(&InspectorConfig::default());
        let mut log = Vec::new();
        log_step_threw(&mut log, &inspector, "event:load", 7, message.to_string());
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(matches!(&log[0].outcome, ScriptOutcome::Threw(m) if m == message), "{log:?}");
        assert_eq!(log[0].source, "event:load");
        assert_eq!(log[0].elapsed_ms, 7);
        let marked = LOAD_STOPPED.with(|stopped| stopped.borrow().contains(&VIEW));
        forget_load_stop(EngineViewId(VIEW));
        SCRIPT_JS.with(|js| js.load_view.set(0));
        assert_eq!(marked, stop, "{message}");
    }
}
