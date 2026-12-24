//! A form whose `action` is protocol-relative (`//host/path`) is submitted
//! to that host with the document's scheme (WHATWG URL). The Wikipedia
//! portal's search form (`action="//www.wikipedia.org/search-redirect.php"`)
//! went to `https://www.wikipedia.org//www.wikipedia.org/search-redirect.php`.

use super::*;

/// `form.submit()` on a page at `doc_url`, and where the page asked to go.
fn submitted(page: &str, doc_url: &str) -> Option<String> {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    engine.load_html(id, page).expect("load_html");
    let doc = Url::parse(doc_url).unwrap();
    let view = engine.views.get_mut(&id).expect("view");
    view.url = Some(doc.clone());
    let bindings = view.bindings.as_ref().expect("bindings");
    bindings.set_location(&doc).unwrap();
    bindings.evaluate("document.getElementById('f').submit()").unwrap();
    engine.take_script_navigation(id)
}

#[test]
fn a_protocol_relative_action_takes_the_documents_scheme() {
    let page = r#"<html><body><form id="f" action="//example.test/s"></form></body></html>"#;
    assert_eq!(submitted(page, "https://www.example.org/dir/page").as_deref(), Some("https://example.test/s?"));
    assert_eq!(submitted(page, "http://www.example.org/").as_deref(), Some("http://example.test/s?"));
}

#[test]
fn the_wikipedia_portal_search_goes_to_search_redirect() {
    let page = r#"<html><body><form id="f" action="//www.wikipedia.org/search-redirect.php">
<input name="family" value="Wikipedia" type="hidden"><input name="search" value="rust"></form></body></html>"#;
    assert_eq!(
        submitted(page, "https://www.wikipedia.org/").as_deref(),
        Some("https://www.wikipedia.org/search-redirect.php?family=Wikipedia&search=rust")
    );
}

// NAV-FORMS: where a form submission or a link goes, against Chrome for Testing
// 148.0.7778.216 (tools/parity_oracle/form_navigation_cases.py, cases and answers in
// tools/parity_oracle/form_navigation_cases.json). Each case page's script submits a
// form or clicks a link; Chrome's answer is the path and query it requested, or
// `stayed`. Runs in the headless engine suite.
//
// - A GET submission replaces the action's query (HTML "mutate action URL"); it used
//   to append to it.
// - `<base href>` is the base for a form's action and a followed link; a form with
//   no action goes to the document's URL. Both used the document's URL.
// - `<select>` submits its selected options (the first one when none is selected and
//   it is not `multiple`); the submitter's `formaction` and `formmethod`; controls
//   associated by `form="id"`, inside the form or not. All were skipped.

/// The case pages and Chrome's answers.
const CASES: &str = include_str!("../../../../tools/parity_oracle/form_navigation_cases.json");

/// Load `html` with its `onload` script held back, as the document at `doc_url`, then
/// run the script and take where the page asked to go.
fn run_case(html: &str, doc_url: &str) -> (Engine, EngineViewId, Option<ScriptNavigation>) {
    let open = "<script>onload=function(){";
    let at = html.find(open).expect("a case script");
    let end = html[at..].find("}</script>").expect("the script's end") + at;
    let script = &html[at + open.len()..end];
    let page = format!("{}{}", &html[..at], &html[end + "}</script>".len()..]);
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
    // As a script of the page's own, named, so its frames are the page's.
    bindings.evaluate_named(script, "https://site.test/app.js").unwrap();
    let nav = engine.take_script_navigation_detail(id);
    (engine, id, nav)
}

/// The case's page without its script, clicked at (`x`, `y`) by a person: where the
/// click navigates, as [`landed`] prints it.
fn run_click_case(html: &str, doc_url: &str, x: f32, y: f32) -> String {
    let open = "<script>onload=function(){";
    let at = html.find(open).expect("a case script");
    let end = html[at..].find("}</script>").expect("the script's end") + at;
    let page = format!("{}{}", &html[..at], &html[end + "}</script>".len()..]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine.load_html(id, &page).expect("load_html");
    let doc = Url::parse(doc_url).unwrap();
    let view = engine.views.get_mut(&id).expect("view");
    view.url = Some(doc.clone());
    view.bindings.as_ref().expect("bindings").set_location(&doc).unwrap();
    match engine.click_at_point(id, x, y).navigate {
        None => "stayed".into(),
        Some(url) => {
            let url = Url::parse(&url).expect("an absolute URL");
            match url.query() {
                Some(q) => format!("{}?{}", url.path(), q),
                None => url.path().to_string(),
            }
        }
    }
}

/// What the probe prints: the path and query, or `stayed`.
fn landed(nav: Option<&ScriptNavigation>) -> String {
    match nav {
        None => "stayed".into(),
        Some(nav) => {
            let url = Url::parse(&nav.url).expect("an absolute URL");
            match url.query() {
                Some(q) => format!("{}?{}", url.path(), q),
                None => url.path().to_string(),
            }
        }
    }
}

#[test]
fn form_submissions_and_links_go_where_chrome_goes() {
    let cases: serde_json::Value = serde_json::from_str(CASES).expect("cases");
    let mut wrong = Vec::new();
    for (i, case) in cases["cases"].as_array().expect("cases").iter().enumerate() {
        let name = case["name"].as_str().unwrap();
        let chrome = case["chrome"].as_str().unwrap();
        let doc_url = format!("http://127.0.0.1:8000/case/{i}");
        // A case with a `click` is the person's click at that point (Chrome's page
        // dispatches a click event with those client coordinates).
        let html = case["html"].as_str().unwrap();
        // `armed`: the engine holds a POST for the load of the URL it navigates to
        // (POST-NAVIGATION); Chrome's answer then reads `POST <path>`.
        let (ours, armed) = match case["click"].as_array() {
            Some(at) => {
                let (x, y) = (at[0].as_f64().unwrap() as f32, at[1].as_f64().unwrap() as f32);
                (run_click_case(html, &doc_url, x, y), false)
            }
            None => {
                let (engine, id, nav) = run_case(html, &doc_url);
                let armed = engine.views.get(&id).is_some_and(|v| v.armed_post.borrow().is_some());
                (landed(nav.as_ref()), armed)
            }
        };
        let is_post = chrome.starts_with("POST ");
        let want = chrome.strip_prefix("POST ").unwrap_or(chrome);
        if ours != want || armed != is_post {
            wrong.push(format!("{name}: {ours}{} (Chrome {chrome})", if armed { " armed POST" } else { "" }));
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The person's click on a link: `<base href>` is its base too (Chrome: the
/// "base href: a clicked link" case).
#[test]
fn a_clicked_link_resolves_against_the_base_element() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine
        .load_html(
            id,
            r#"<html><head><base href="/base/dir/"></head><body style="margin:0">
<a href="next?p=1" style="display:block;width:300px;height:100px">next</a></body></html>"#,
        )
        .expect("load_html");
    engine.views.get_mut(&id).unwrap().url = Some(Url::parse("http://127.0.0.1:8000/case/4").unwrap());
    assert_eq!(
        engine.link_at_point(id, 20.0, 20.0).as_deref(),
        Some("http://127.0.0.1:8000/base/dir/next?p=1")
    );
}

/// NAV-FORMS (5): a script navigation says what asked for it (the kind) and from where
/// (the page's innermost frames), for the app's "Script navigation" log line.
#[test]
fn a_script_navigation_names_its_kind_and_frames() {
    let page = r#"<!doctype html><html><body><a id=a href="/next">n</a>
<form id=f action="/s"><input name=q value=x></form><script>onload=function(){}</script></body></html>"#;
    for (script, kind, frame) in [
        ("function viaLink(){document.getElementById('a').click()} viaLink()", "link", "viaLink"),
        ("function viaForm(){document.getElementById('f').requestSubmit()} viaForm()", "form", "viaForm"),
        ("function viaAssign(){location.href='/x'} viaAssign()", "assign", "viaAssign"),
        ("function viaAssignCall(){location.assign('/x')} viaAssignCall()", "assign", "viaAssignCall"),
        ("function viaReplace(){location.replace('/x')} viaReplace()", "replace", "viaReplace"),
        ("function viaReload(){location.reload()} viaReload()", "reload", "viaReload"),
    ] {
        let html = page.replace("onload=function(){}", &format!("onload=function(){{{script}}}"));
        let (_, _, nav) = run_case(&html, "https://site.test/page");
        let nav = nav.unwrap_or_else(|| panic!("{script}: no navigation"));
        assert_eq!(nav.kind, kind, "{script}");
        assert!(
            nav.frames.first().is_some_and(|f| f.contains(frame)),
            "{script}: innermost frame should be {frame}, got {:?}",
            nav.frames
        );
        assert!(nav.frames.len() <= 3, "{script}: at most three frames, got {:?}", nav.frames);
    }
}
