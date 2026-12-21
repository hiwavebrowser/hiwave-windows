//! Pages' alerts, confirms and prompts through the engine
//! (DIALOGS-ALERT-CONFIRM-PROMPT), against the pinned Chrome's answers
//! (CfT 148.0.7778.216, `tools/parity_oracle/dialog_cases.{mjs,json}`):
//! a same-origin frame's dialog reaches the engine's handler for its page's
//! view; the page's script and its timers wait for the dialog; an "are you
//! sure" `onsubmit` stops or lets through the submission; with no handler
//! nothing is shown. A test handler answers from a list and records what it
//! was asked, so no dialog is ever shown. Run by `cargo test -p
//! rustkit-engine --features headless dialogs_tests`.

use super::*;
use crate::error_page_script_tests::{serve, Server};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::Duration;

/// The engine's test hook: answers from `answers` in order (then
/// dismisses) and records each request with its view.
struct Answers {
    answers: RefCell<VecDeque<DialogAnswer>>,
    seen: RefCell<Vec<(EngineViewId, DialogRequest)>>,
}

fn auto_answer(engine: &mut Engine, answers: Vec<DialogAnswer>) -> Rc<Answers> {
    let state = Rc::new(Answers {
        answers: RefCell::new(answers.into()),
        seen: RefCell::new(Vec::new()),
    });
    let s = state.clone();
    engine.set_dialog_handler(Some(Rc::new(
        move |view: EngineViewId, request: &DialogRequest| {
            s.seen.borrow_mut().push((view, request.clone()));
            s.answers
                .borrow_mut()
                .pop_front()
                .unwrap_or(DialogAnswer::Dismiss)
        },
    )));
    state
}

fn site(
    path: &str,
    _cookie: &str,
) -> (u16, &'static str, Vec<(&'static str, &'static str)>, String) {
    let page = match path {
        "/frame" => "<!doctype html><body><iframe src=\"/f/same\"></iframe><script>window.__log=[];onmessage=function(e){__log.push(e.data)}</script></body>",
        "/f/same" => "<!doctype html><script>onload=function(){parent.postMessage('frame:'+confirm('from frame'),'*')}</script>",
        "/block" => "<!doctype html><body><script>window.__log=[];onload=function(){setTimeout(function(){__log.push('timer')},0);__log.push('before');__log.push(String(confirm('wait')));__log.push('after')}</script></body>",
        "/form" => "<!doctype html><body style=\"margin:0\"><form action=\"/done\" onsubmit=\"return confirm('delete?')\"><button id=b style=\"display:block;width:200px;height:50px\">delete</button></form></body>",
        "/done" => "<!doctype html><p>done</p>",
        _ => return (404, "text/plain", vec![], String::new()),
    };
    (200, "text/html", vec![], page.to_string())
}

fn engine_with_frames() -> (Engine, EngineViewId, tokio::runtime::Runtime) {
    let config = EngineConfig {
        nested_contexts: true,
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 300,
            height: 200,
        })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    (engine, view, rt)
}

fn load(
    engine: &mut Engine,
    view: EngineViewId,
    rt: &tokio::runtime::Runtime,
    server: &Server,
    path: &str,
) {
    rt.block_on(engine.load_url(view, server.url(path)))
        .expect("load");
}

/// Pump the page until `done` answers true about `__log`, or 5 s.
fn log_until(
    engine: &mut Engine,
    view: EngineViewId,
    rt: &tokio::runtime::Runtime,
    done: impl Fn(&str) -> bool,
) -> String {
    let start = std::time::Instant::now();
    loop {
        rt.block_on(engine.pump_live(view, 50));
        let log = engine
            .execute_script(view, "String((window.__log || []).join(','))")
            .unwrap_or_default();
        // execute_script answers the value's debug form: String("...").
        let log = log
            .strip_prefix("String(\"")
            .and_then(|l| l.strip_suffix("\")"))
            .unwrap_or(&log)
            .to_string();
        if done(&log) || start.elapsed() > Duration::from_secs(5) {
            return log;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Chrome's `a same-origin iframe's confirm`: the frame's dialog is asked
/// of the page's view, marked as a frame's, and its answer is the frame's.
#[test]
fn a_same_origin_frames_confirm_reaches_the_handler() {
    let server = serve(site);
    let (mut engine, view, rt) = engine_with_frames();
    let answers = auto_answer(&mut engine, vec![DialogAnswer::Accept]);
    load(&mut engine, view, &rt, &server, "/frame");
    let log = log_until(&mut engine, view, &rt, |l| !l.is_empty());
    assert_eq!(log, "frame:true");
    let seen = answers.seen.borrow();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let (asked_view, request) = &seen[0];
    assert_eq!(*asked_view, view);
    assert_eq!(
        (request.kind, request.message.as_str(), request.frame),
        (DialogKind::Confirm, "from frame", true)
    );
    assert_eq!(
        request.origin,
        server.url("/").origin().ascii_serialization()
    );
}

/// Chrome's `a dialog blocks script and timers`: a timer due during the
/// dialog runs after the script that opened it.
#[test]
fn a_dialog_blocks_script_and_timers() {
    let server = serve(site);
    let (mut engine, view, rt) = engine_with_frames();
    engine.set_dialog_handler(Some(Rc::new(|_: EngineViewId, _: &DialogRequest| {
        std::thread::sleep(Duration::from_millis(300));
        DialogAnswer::Accept
    })));
    load(&mut engine, view, &rt, &server, "/block");
    assert_eq!(
        log_until(&mut engine, view, &rt, |l| l.contains("timer")),
        "before,true,after,timer"
    );
}

/// The "are you sure" form: `onsubmit="return confirm(...)"`. Cancel stops
/// the submission; OK lets it through.
#[test]
fn a_confirm_in_onsubmit_decides_the_submission() {
    for (answer, submits) in [(DialogAnswer::Dismiss, false), (DialogAnswer::Accept, true)] {
        let server = serve(site);
        let (mut engine, view, rt) = engine_with_frames();
        let answers = auto_answer(&mut engine, vec![answer.clone()]);
        load(&mut engine, view, &rt, &server, "/form");
        engine.mouse_down_at_point(view, 100.0, 25.0);
        let clicked = engine.click_at_point(view, 100.0, 25.0);
        let navigation = clicked
            .navigate
            .or_else(|| engine.take_script_navigation(view));
        assert_eq!(
            answers.seen.borrow().len(),
            1,
            "{answer:?}: the confirm was not asked"
        );
        assert_eq!(
            navigation.as_deref().is_some_and(|u| u.contains("/done")),
            submits,
            "{answer:?}: {navigation:?}"
        );
    }
}

/// With no handler (a headless capture), nothing is shown and the page
/// reads a cancelled confirm.
#[test]
fn without_a_handler_the_confirm_is_cancelled() {
    let server = serve(site);
    let (mut engine, view, rt) = engine_with_frames();
    load(&mut engine, view, &rt, &server, "/block");
    assert_eq!(
        log_until(&mut engine, view, &rt, |l| l.contains("timer")),
        "before,false,after,timer"
    );
}

// ---------------------------------------------------------------------
// The content thread (the app's default): the dialog goes to the window as
// a PageEvent and the page waits; the window thread never waits on it.
// ---------------------------------------------------------------------

fn content_thread() -> crate::content_thread::ContentThread {
    crate::content_thread::ContentThread::spawn(
        crate::EngineBuilder::new()
            .javascript_enabled(true)
            .script_budget_ms(5_000),
        Bounds {
            x: 0,
            y: 0,
            width: 300,
            height: 200,
        },
    )
    .expect("content thread spawns")
}

/// The first dialog the page publishes, within 5 s.
fn next_dialog(
    thread: &crate::content_thread::ContentThread,
) -> (DialogRequest, crate::DialogReply) {
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        for event in thread.poll() {
            if let crate::PageEvent::Dialog { request, reply } = event {
                return (request, reply);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no dialog reached the window");
}

fn eval(thread: &crate::content_thread::ContentThread, script: &str) -> String {
    let rx = thread.eval(script);
    let start = std::time::Instant::now();
    let mut rx = rx;
    loop {
        match rx.try_recv() {
            Ok(answer) => return answer.unwrap_or_else(|e| e),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => return "closed".into(),
            Err(_) if start.elapsed() > Duration::from_secs(5) => return "no answer".into(),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

const ASKS: &str = "<!doctype html><body><script>window.r='waiting';setTimeout(function(){r=String(confirm('sure?'))},0)</script></body>";

/// The window answers; the page's script goes on with it.
#[test]
fn the_window_answers_a_content_threads_dialog() {
    let thread = content_thread();
    let _ = thread.load_html(ASKS);
    let (request, reply) = next_dialog(&thread);
    assert_eq!(
        (request.kind, request.message.as_str()),
        (DialogKind::Confirm, "sure?")
    );
    reply.answer(DialogAnswer::Accept);
    let start = std::time::Instant::now();
    let mut got = eval(&thread, "r");
    while got.contains("waiting") && start.elapsed() < Duration::from_secs(5) {
        got = eval(&thread, "r");
    }
    assert!(got.contains("true"), "{got}");
    assert!(!reply.abandoned());
}

/// A navigation while the dialog is up ends the wait as a cancel; the reply
/// says the dialog was abandoned, and the page goes on to the next document.
#[test]
fn a_navigation_ends_a_dialogs_wait() {
    let thread = content_thread();
    let _ = thread.load_html(ASKS);
    let (_, reply) = next_dialog(&thread);
    thread.navigate(Url::parse("about:blank").unwrap());
    let start = std::time::Instant::now();
    while !reply.abandoned() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(reply.abandoned(), "the page still waits on the dialog");
    assert_ne!(
        eval(&thread, "1"),
        "no answer",
        "the page thread did not go on"
    );
}

/// Closing the tab while the dialog is up: the page thread exits.
#[test]
fn closing_ends_a_dialogs_wait() {
    let thread = content_thread();
    let _ = thread.load_html(ASKS);
    let (_, reply) = next_dialog(&thread);
    thread.shutdown();
    let start = std::time::Instant::now();
    while !thread.exited() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        thread.exited(),
        "the page thread is still waiting on the dialog"
    );
    assert!(reply.abandoned());
}

/// A reply the window drops (a tab it threw away) is a cancel.
#[test]
fn a_dropped_reply_is_a_cancel() {
    let thread = content_thread();
    let _ = thread.load_html(ASKS);
    let (_, reply) = next_dialog(&thread);
    drop(reply);
    let start = std::time::Instant::now();
    let mut got = eval(&thread, "r");
    while got.contains("waiting") && start.elapsed() < Duration::from_secs(5) {
        got = eval(&thread, "r");
    }
    assert!(got.contains("false"), "{got}");
}

/// Inline mode (`HIWAVE_CONTENT_THREAD=0`, the same-thread endpoint): the
/// page's script runs on the window's thread, so a wait there would hold
/// the window. No dialog is published and none waits; the page reads a
/// cancel.
#[test]
fn an_inline_pages_dialog_never_waits() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 300,
            height: 200,
        })
        .expect("view");
    let (handle, mut endpoint) = crate::connect(engine, view);
    let (reply, _loaded) = tokio::sync::oneshot::channel();
    handle.send(crate::PageCmd::LoadHtml {
        html: "<!doctype html><script>window.r = String(confirm('sure?'))</script>".into(),
        nav_id: 1,
        internal_page: false,
        reply,
    });
    let start = std::time::Instant::now();
    endpoint.drain(None);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window thread waited {:?}",
        start.elapsed()
    );
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    handle.send(crate::PageCmd::Eval {
        script: "r".into(),
        reply,
    });
    endpoint.drain(None);
    assert!(rx
        .try_recv()
        .expect("answered")
        .expect("ran")
        .contains("false"));
    assert!(!handle
        .drain_events()
        .iter()
        .any(|e| matches!(e, crate::PageEvent::Dialog { .. })));
}
