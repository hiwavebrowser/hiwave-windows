//! WINDOW-OPEN: `window.open`, `<a target>` and `<form target>` against Chrome for
//! Testing 148.0.7778.216 with its popup blocker on and a person's clicks
//! (`tools/parity_oracle/window_open_cases.mjs`, cases and answers in
//! `tools/parity_oracle/window_open_cases.json`). Runs in the headless engine suite
//! (`cargo test -p rustkit-engine --lib --features headless window_open`).
//!
//! - `window.open` was not defined. With a user activation it asks the embedder for a
//!   tab ([`Engine::take_open_requests`]) and spends the activation (one tab per
//!   click); without one it returns null. `noopener`/`noreferrer` give no opener and a
//!   null return. `_self` navigates the page.
//! - A link with another target was loaded in the page itself (a person's click) or not
//!   followed at all (script's `click()`); a form with one was submitted in the page.
//!   Both open a tab now, with the same activation rule.

use super::*;

/// The case pages and Chrome's answers.
const CASES: &str = include_str!("../../../../tools/parity_oracle/window_open_cases.json");

/// What a script evaluates to in the view, as a string.
fn eval(engine: &Engine, id: EngineViewId, script: &str) -> String {
    match engine.views[&id].bindings.as_ref().expect("bindings").evaluate(script) {
        Ok(rustkit_js::JsValue::String(s)) => s,
        Ok(other) => format!("{other:?}"),
        Err(e) => format!("threw: {e}"),
    }
}

/// The path and query of an absolute URL; an `about:` URL whole.
fn short(url: &str) -> String {
    let url = Url::parse(url).expect("an absolute URL");
    if url.scheme() == "about" {
        return url.to_string();
    }
    match url.query() {
        Some(q) => format!("{}?{}", url.path(), q),
        None => url.path().to_string(),
    }
}

/// Load the case as the document at `doc_url`, run its script, click what `act` names
/// as a person would (mouse down, then up and click), let 200 ms of the page's timers run, and answer as the probe does:
/// `tabs=... ret=... page=...`.
fn run(html: &str, doc_url: &str, act: &str) -> String {
    let open = "<script>onload=function(){";
    let (page, script) = match html.find(open) {
        Some(at) => {
            let end = html[at..].find("}</script>").expect("the script's end") + at;
            (
                format!("{}{}", &html[..at], &html[end + "}</script>".len()..]),
                Some(html[at + open.len()..end].to_string()),
            )
        }
        None => (html.to_string(), None),
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    engine.load_html(id, &page).expect("load_html");
    let doc = Url::parse(doc_url).unwrap();
    let view = engine.views.get_mut(&id).expect("view");
    view.url = Some(doc.clone());
    let bindings = view.bindings.as_ref().expect("bindings");
    bindings.set_location(&doc).unwrap();
    let _ = bindings.take_navigation_requests_with_replace();
    // A script that throws (`window.open` undefined) is an answer, not a harness failure.
    let threw = script.as_ref().and_then(|script| bindings.evaluate_named(script, "https://site.test/app.js").err());
    let mut navigated = None;
    if let Some(target) = act.strip_prefix("click:") {
        let rect = eval(
            &engine,
            id,
            &format!("var r = document.getElementById('{target}').getBoundingClientRect(); (r.left + r.width / 2) + ',' + (r.top + r.height / 2)"),
        );
        let (x, y) = rect.split_once(',').expect("a rect");
        // A person's click is the whole sequence: pointerdown/mousedown, then
        // pointerup/mouseup and click (R1 on #1850: only the down grants activation).
        let (x, y): (f32, f32) = (x.parse().unwrap(), y.parse().unwrap());
        engine.mouse_down_at_point(id, x, y);
        navigated = engine.click_at_point(id, x, y).navigate;
    }
    rt.block_on(engine.pump_live(id, 200));
    let navigated = navigated.or_else(|| engine.take_script_navigation_detail(id).map(|nav| nav.url));
    let tabs: Vec<String> = engine
        .take_open_requests(id)
        .into_iter()
        .map(|r| {
            let post = r.post.as_ref().map(|p| format!("+POST:{}", String::from_utf8_lossy(&p.body))).unwrap_or_default();
            format!("{}{post}{}", short(&r.url), if r.opener { "+opener" } else { "" })
        })
        .collect();
    let tabs = if tabs.is_empty() { "none".to_string() } else { tabs.join(",") };
    match navigated {
        Some(url) => format!("tabs={tabs} ret=gone page={}", short(&url)),
        None => {
            let ret = eval(&engine, id, "String(window.__ret)");
            let ret = if threw.is_some() && ret == "undefined" { "threw".to_string() } else { ret };
            format!("tabs={tabs} ret={ret} page=stayed")
        }
    }
}

#[test]
fn window_open_and_targets_go_where_chrome_goes() {
    let cases: serde_json::Value = serde_json::from_str(CASES).expect("cases");
    let mut wrong = Vec::new();
    for (i, case) in cases["cases"].as_array().expect("cases").iter().enumerate() {
        let name = case["name"].as_str().unwrap();
        let chrome = case["chrome"].as_str().unwrap();
        let ours = run(
            case["html"].as_str().unwrap(),
            &format!("http://127.0.0.1:8000/case/{i}"),
            case["act"].as_str().unwrap(),
        );
        if ours != chrome {
            wrong.push(format!("{name}: {ours} (Chrome {chrome})"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// A refused popup is logged, not opened; the take after it is empty.
#[test]
fn a_blocked_popup_is_not_queued() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    engine.load_html(id, "<!doctype html><p>x</p>").expect("load_html");
    let ret = eval(&engine, id, "String(window.open('https://site.test/x'))");
    assert_eq!(ret, "null");
    assert!(engine.take_open_requests(id).is_empty());
}


/// A local server for the POST cases: `/p` is the form page, anything else answers with
/// `<pre id=landed>METHOD path body</pre>`, as the Chrome probe's server does.
fn serve_post_case(page: &'static str) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            let end = loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
                if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i + 4);
                }
            };
            let Some(end) = end else { continue };
            let head = String::from_utf8_lossy(&request[..end]).to_string();
            let length: usize = head
                .lines()
                .find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case("content-length")))
                .and_then(|(_, v)| v.trim().parse().ok())
                .unwrap_or(0);
            while request.len() < end + length {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let mut first = head.lines().next().unwrap_or("").split(' ');
            let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or("/"));
            let body = if path == "/p" {
                page.to_string()
            } else {
                let sent = String::from_utf8_lossy(&request[end..]);
                let text = format!("{method} {path} {sent}").replace('&', "&amp;").replace('<', "&lt;");
                format!("<!doctype html><pre id=landed>{text}</pre>")
            };
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    port
}

/// A person's click on a `method=post target=_blank` form's submit button opens a tab, and
/// that tab's load is the POST with the form's body, as Chrome 148 sends it
/// (`window_open_cases.json`: `tabs=/one/s+POST:q=x&r=a+b%26c`). The app's single content
/// view loads the new tab's URL next, as here. Never a GET that drops the body.
#[test]
fn a_post_form_aimed_at_a_new_tab_sends_its_body_there() {
    const PAGE: &str = "<!doctype html><html><body style=\"margin:0\"><form method=post action=\"/s\" target=_blank>\
<input name=q value=x><input name=r value=\"a b&amp;c\">\
<button id=b style=\"display:block;margin:0;width:200px;height:40px\">go</button></form></body></html>";
    let port = serve_post_case(PAGE);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    rt.block_on(engine.load_url(id, Url::parse(&format!("http://127.0.0.1:{port}/p")).unwrap()))
        .expect("the form page loads");
    // The button sits below the two inputs' line: click its centre, as the case table does.
    let rect = eval(
        &engine,
        id,
        "var r = document.getElementById('b').getBoundingClientRect(); (r.left + r.width / 2) + ',' + (r.top + r.height / 2)",
    );
    let (x, y) = rect.split_once(',').expect("a rect");
    let (x, y): (f32, f32) = (x.parse().unwrap(), y.parse().unwrap());
    // A person's click: the press grants activation, then the click submits (R1 on #1850).
    engine.mouse_down_at_point(id, x, y);
    let outcome = engine.click_at_point(id, x, y);
    assert_eq!(outcome.navigate, None, "a form aimed at _blank leaves this page alone");
    // Let the page's tasks run, as the case table does.
    rt.block_on(engine.pump_live(id, 200));
    let opened = engine.take_open_requests(id);
    assert_eq!(opened.len(), 1, "one tab: {opened:?}");
    rt.block_on(engine.load_url(id, Url::parse(&opened[0].url).unwrap())).expect("the new tab loads");
    let landed = eval(&engine, id, "document.getElementById('landed') ? document.getElementById('landed').textContent : 'NO PAGE'");
    assert_eq!(landed, "POST /s q=x&r=a+b%26c", "what the new tab's server saw");
}
