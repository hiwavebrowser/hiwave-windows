//! NAV-FORMS-2: relative URLs under `<base href>` (the location setters, `pushState`, an
//! anchor's URL parts, `<script src>`) and implicit submission (Enter in a field), against
//! Chrome for Testing 148.0.7778.216 (`tools/parity_oracle/nav_forms2_cases.mjs`, cases
//! and answers in `tools/parity_oracle/nav_forms2_cases.json`). Runs in the headless
//! engine suite (`cargo test -p rustkit-engine --lib --features headless nav_forms2`).
//!
//! - A relative URL given to `location.href`, `assign`, `replace`, `window.location` or
//!   `history.pushState`, or read back from an anchor, is parsed against the document
//!   base URL. It was parsed against the document's address.
//! - A parser-inserted `<script src>` is fetched from the base URL in force where the
//!   parser meets it: the first `<base href>` before it in tree order, else the
//!   document's address. It always used the document's address.
//! - Enter in a field clicks the form's default button: the first submit button in tree
//!   order whose form owner is the form, `form="id"` ones included. With none, the form
//!   is submitted only when at most one of its fields blocks implicit submission.

use super::error_page_script_tests::serve;
use super::*;
use std::sync::Mutex;

/// The case pages and Chrome's answers.
const CASES: &str = include_str!("../../../../tools/parity_oracle/nav_forms2_cases.json");

/// Cases measured in Chrome but not answerable here yet, and why.
const NOT_HERE: &[(&str, &str)] = &[("window.open relative under base", "window.open is not implemented (row WINDOW-OPEN)")];

/// The page the request-log server answers `/case/<n>` with.
static PAGE: Mutex<String> = Mutex::new(String::new());

fn case_site(path: &str, _cookie: &str) -> (u16, &'static str, Vec<(&'static str, &'static str)>, String) {
    if path.starts_with("/case/") {
        return (200, "text/html; charset=utf-8", vec![], PAGE.lock().unwrap().clone());
    }
    if path.ends_with(".js") {
        return (200, "text/javascript", vec![], "/* fetched */".into());
    }
    (404, "text/plain", vec![], "not found".into())
}

/// The case's page, with its `onload` script cut out and returned apart.
fn split_script(html: &str) -> (String, Option<String>) {
    let open = "<script>onload=function(){";
    let Some(at) = html.find(open) else {
        return (html.to_string(), None);
    };
    let end = html[at..].find("}</script>").expect("the script's end") + at;
    let script = html[at + open.len()..end].to_string();
    (format!("{}{}", &html[..at], &html[end + "}</script>".len()..]), Some(script))
}

/// The path and query of an absolute URL.
fn path_and_query(url: &str) -> String {
    let url = Url::parse(url).expect("an absolute URL");
    match url.query() {
        Some(q) => format!("{}?{}", url.path(), q),
        None => url.path().to_string(),
    }
}

/// Load the page as the document at `doc_url`, run its script, press Enter in the field
/// `act` names or click where it says (a person's click), and say where the page went: the path and query of the
/// navigation it asked for, else the text of its `#landed`, else `stayed`.
fn landed_case(html: &str, doc_url: &str, act: &str) -> String {
    let (page, script) = split_script(html);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine.load_html(id, &page).expect("load_html");
    let doc = Url::parse(doc_url).unwrap();
    let view = engine.views.get_mut(&id).expect("view");
    view.url = Some(doc.clone());
    let bindings = view.bindings.as_ref().expect("bindings");
    bindings.set_location(&doc).unwrap();
    let _ = bindings.take_navigation_requests_with_replace();
    if let Some(script) = &script {
        bindings.evaluate_named(script, "https://site.test/app.js").unwrap();
    }
    if let Some(field) = act.strip_prefix("enter:") {
        let node = engine.views[&id].document.as_ref().unwrap().get_element_by_id(field).expect("the field");
        engine.focus_element(id, node.id).expect("focus");
        return engine.submit_focused_form(id).map_or_else(|| "stayed".into(), |url| path_and_query(&url));
    }
    if let Some(at) = act.strip_prefix("click:") {
        let (x, y) = at.split_once(',').expect("x,y");
        let outcome = engine.click_at_point(id, x.parse().unwrap(), y.parse().unwrap());
        return outcome.navigate.map_or_else(|| "stayed".into(), |url| path_and_query(&url));
    }
    if let Some(nav) = engine.take_script_navigation_detail(id) {
        return path_and_query(&nav.url);
    }
    match engine.views[&id].bindings.as_ref().unwrap().evaluate("var l = document.getElementById('landed'); l ? l.textContent : null") {
        Ok(rustkit_js::JsValue::String(text)) => text,
        _ => "stayed".into(),
    }
}

/// Load `/case/<i>` from a server that logs requests, and list what else the page
/// fetched, in order.
fn requests_case(html: &str, i: usize) -> String {
    *PAGE.lock().unwrap() = html.to_string();
    let server = serve(case_site);
    let (mut engine, view, rt) = super::error_page_script_tests::engine();
    let page = format!("/case/{i}");
    rt.block_on(engine.load_url(view, server.url(&page))).expect("load_url");
    let fetched: Vec<String> = server
        .requests()
        .into_iter()
        .map(|(target, _)| target)
        .filter(|t| *t != page && t != "/favicon.ico")
        .collect();
    if fetched.is_empty() {
        "none".into()
    } else {
        fetched.join(",")
    }
}

/// A comma-joined list, sorted.
fn sorted(list: &str) -> String {
    let mut items: Vec<&str> = list.split(',').collect();
    items.sort_unstable();
    items.join(",")
}

#[test]
fn relative_urls_and_enter_go_where_chrome_goes() {
    let cases: serde_json::Value = serde_json::from_str(CASES).expect("cases");
    let mut wrong = Vec::new();
    for (i, case) in cases["cases"].as_array().expect("cases").iter().enumerate() {
        let name = case["name"].as_str().unwrap();
        if NOT_HERE.iter().any(|(n, _)| *n == name) {
            continue;
        }
        let html = case["html"].as_str().unwrap();
        let chrome = case["chrome"].as_str().unwrap();
        let (ours, chrome) = match case["answer"].as_str().unwrap() {
            // The engine fetches a page's scripts concurrently, so the order they reach
            // the server is a race (1 run in 7 put an async script first); what the
            // cases test is which URLs, so both sides compare sorted.
            "requests" => (sorted(&requests_case(html, i)), sorted(chrome)),
            _ => (
                landed_case(html, &format!("http://127.0.0.1:8000/case/{i}"), case["act"].as_str().unwrap()),
                chrome.to_string(),
            ),
        };
        if ours != chrome {
            wrong.push(format!("{name}: {ours} (Chrome {chrome})"));
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}
