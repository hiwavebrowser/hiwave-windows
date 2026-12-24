//! POST-NAVIGATION: a form POST reaches the server as Chrome sends it, and what comes back is the page.
//! Until now `form_submission` returned `None` for any method but GET ("Only GET is wired"), so
//! logins, comments and POST searches did nothing. The page is served by a local server that
//! answers a submit with an echo of the request it saw, in the same format Chrome 148 captured it
//! (Chrome for Testing 148.0.7778.216, headless, the same pages on a local server, 2026-12-09;
//! the server and the captured output are in the PR). Each test clicks the submit button of a form
//! on the page, loads the navigation the engine asks for the way the app does, and compares the
//! echo with Chrome's, the port aside. The cases are the three encodings and the five redirect
//! statuses a login runs into.
//!
//! Runs in the engine headless lib suite (gate stage 1).

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

const CHROME_URLENC: &str = r####"method=POST
path=/echo
content-type=application/x-www-form-urlencoded
origin=http://127.0.0.1:18931
referer=http://127.0.0.1:18931/p/urlenc
cookie=None
content-length=50
body="a=x+y&b=%C3%A9%26%3D%3B&h=&t=l1%0D%0Al2&c=on&go=Go""####;
const CHROME_MULTIPART: &str = r####"method=POST
path=/echo
content-type=multipart/form-data; boundary=BOUNDARY
origin=http://127.0.0.1:18931
referer=http://127.0.0.1:18931/p/multipart
cookie=None
content-length=*
body="--BOUNDARY\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nx y\r\n--BOUNDARY\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\n\u00e9&=;\r\n--BOUNDARY\r\nContent-Disposition: form-data; name=\"h\"\r\n\r\n\r\n--BOUNDARY\r\nContent-Disposition: form-data; name=\"t\"\r\n\r\nl1\r\nl2\r\n--BOUNDARY\r\nContent-Disposition: form-data; name=\"c\"\r\n\r\non\r\n--BOUNDARY\r\nContent-Disposition: form-data; name=\"go\"\r\n\r\nGo\r\n--BOUNDARY--\r\n""####;
const CHROME_TEXTPLAIN: &str = r####"method=POST
path=/echo
content-type=text/plain
origin=http://127.0.0.1:18931
referer=http://127.0.0.1:18931/p/textplain
cookie=None
content-length=43
body="a=x y\r\nb=\u00e9&=;\r\nh=\r\nt=l1\r\nl2\r\nc=on\r\ngo=Go\r\n""####;
const CHROME_301: &str = r####"method=GET
path=/after
content-type=None
origin=None
referer=http://127.0.0.1:18931/p/301
cookie=None
content-length=None
body="""####;
const CHROME_302: &str = r####"method=GET
path=/after
content-type=None
origin=None
referer=http://127.0.0.1:18931/p/302
cookie=None
content-length=None
body="""####;
const CHROME_303: &str = r####"method=GET
path=/after
content-type=None
origin=None
referer=http://127.0.0.1:18931/p/303
cookie=None
content-length=None
body="""####;
const CHROME_307: &str = r####"method=POST
path=/after
content-type=application/x-www-form-urlencoded
origin=http://127.0.0.1:18931
referer=http://127.0.0.1:18931/p/307
cookie=None
content-length=50
body="a=x+y&b=%C3%A9%26%3D%3B&h=&t=l1%0D%0Al2&c=on&go=Go""####;
const CHROME_308: &str = r####"method=POST
path=/after
content-type=application/x-www-form-urlencoded
origin=http://127.0.0.1:18931
referer=http://127.0.0.1:18931/p/308
cookie=None
content-length=50
body="a=x+y&b=%C3%A9%26%3D%3B&h=&t=l1%0D%0Al2&c=on&go=Go""####;

/// `serve`'s request log is not needed here: what the server saw comes back in the echo page.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            std::thread::spawn(move || answer(stream));
        }
    });
    port
}

fn answer(mut stream: std::net::TcpStream) {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    let end = loop {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
        if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&request[..end]).to_string();
    let mut lines = head.lines();
    let line = lines.next().unwrap_or("").to_string();
    let header = |name: &str| {
        head.lines()
            .skip(1)
            .find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(name)))
            .map(|(_, v)| v.trim().to_string())
    };
    let length: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    while request.len() < end + length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    }
    let body = String::from_utf8_lossy(&request[end..]).to_string();
    let mut parts = line.split(' ');
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let reply = |code: u16, extra: &str, page: &str| {
        format!(
            "HTTP/1.1 {code} Status\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{extra}\r\n{page}",
            page.len()
        )
    };
    let out = if let Some(case) = path.strip_prefix("/p/") {
        reply(200, "", &form_page(case))
    } else if method == "POST" && path == "/redir" {
        let code: u16 = query.strip_prefix("code=").and_then(|c| c.parse().ok()).unwrap_or(302);
        reply(code, "Location: /after\r\n", "moved")
    } else if path == "/echo" || path == "/after" {
        let content_type = header("content-type");
        let boundary = content_type.as_deref().and_then(|c| c.split("boundary=").nth(1)).map(str::to_string);
        let shown_type = content_type.as_deref().map(|c| match c.split_once("boundary=") {
            Some((head, _)) => format!("{head}boundary=BOUNDARY"),
            None => c.to_string(),
        });
        let multipart = content_type.as_deref().is_some_and(|c| c.contains("multipart"));
        let shown_body = match &boundary {
            Some(b) => body.replace(b.as_str(), "BOUNDARY"),
            None => body.clone(),
        };
        let none = |v: Option<String>| v.unwrap_or_else(|| "None".to_string());
        let text = format!(
            "method={method}\npath={path}\ncontent-type={}\norigin={}\nreferer={}\ncookie={}\ncontent-length={}\nbody={}",
            none(shown_type),
            none(header("origin")),
            none(header("referer")),
            none(header("cookie")),
            if multipart { "*".to_string() } else { none(header("content-length")) },
            json_string(&shown_body),
        );
        let escaped = text.replace('&', "&amp;").replace('<', "&lt;");
        reply(200, "", &format!("<!doctype html><pre id=\"r\">{escaped}</pre>"))
    } else {
        reply(404, "", "no")
    };
    let _ = stream.write_all(out.as_bytes());
}

/// The page Chrome was given: one form, auto-clicked by its script, to `/echo` for the three
/// encodings or to `/redir?code=N` for a redirect.
fn form_page(case: &str) -> String {
    // The submitter's own formenctype wins over the form's enctype (Chrome 148, measured).
    if let Some((enctype, formenctype)) = match case {
        "fencplain" => Some(("", "text/plain")),
        "fencmulti" => Some((" enctype=\"text/plain\"", "multipart/form-data")),
        _ => None,
    } {
        return format!(
            "<!doctype html><html><body><form method=\"post\" action=\"/echo\"{enctype}><input name=\"q\" value=\"1\">\
<input type=\"submit\" id=\"go\" name=\"s\" value=\"S\" formenctype=\"{formenctype}\"></form>\
<script>document.getElementById('go').click();</script></body></html>"
        );
    }
    let enctype = match case {
        "multipart" => " enctype=\"multipart/form-data\"",
        "textplain" => " enctype=\"text/plain\"",
        _ => "",
    };
    let action = match case {
        "urlenc" | "multipart" | "textplain" => "/echo".to_string(),
        // #1998 R2: to another origin (a second server, `cross303-<its port>`), as a login posts to its auth host.
        cross if cross.starts_with("cross303-") => format!("http://127.0.0.1:{}/redir?code=303", &cross[9..]),
        "noref303" => "/redir?code=303".to_string(),
        code => format!("/redir?code={code}"),
    };
    // #1998 R2: a page with `no-referrer` posts with `Origin: null`.
    let head = if case == "noref303" { "<head><meta name=\"referrer\" content=\"no-referrer\"></head>" } else { "" };
    format!(
        "<!doctype html><html>{head}<body><form method=\"post\" action=\"{action}\"{enctype}>\n\
<input name=\"a\" value=\"x y\"><input name=\"b\" value=\"\u{e9}&amp;=;\"><input type=\"hidden\" name=\"h\" value=\"\">\n\
<textarea name=\"t\">l1\nl2</textarea><input type=\"checkbox\" name=\"c\" checked><input type=\"checkbox\" name=\"d\">\n\
<input type=\"submit\" id=\"go\" name=\"go\" value=\"Go\"></form>\n\
<script>document.getElementById('go').click();</script></body></html>"
    )
}

/// Python's `json.dumps` of a string (the format Chrome's echo used): ASCII only.
fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Percent-decode what `encodeURIComponent` produced, so the page text comes back exactly.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// Load `/p/{case}`, take the navigation its click asked for, load that, and compare the echo.
fn check(case: &str, chrome: &str) {
    let port = serve();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 300, height: 200 }).expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let page = Url::parse(&format!("http://127.0.0.1:{port}/p/{case}")).unwrap();
    rt.block_on(engine.load_url(view, page)).expect("the form page loads");
    let next = engine
        .take_script_navigation(view)
        .expect("the click on the submit button asked for a navigation, but the POST was dropped");
    rt.block_on(engine.load_url(view, Url::parse(&next).unwrap())).expect("the submission loads");
    let got = engine
        .execute_script(view, "encodeURIComponent(document.getElementById('r') ? document.getElementById('r').textContent : 'NO ECHO PAGE')")
        .unwrap();
    let got = decode(got.trim_start_matches("String(\"").trim_end_matches("\")"));
    let want = chrome.replace("127.0.0.1:18931", &format!("127.0.0.1:{port}"));
    assert_eq!(got, want, "{case}: the server saw this (left); Chrome 148 sends this (right)");
}

#[test]
fn a_urlencoded_post_form_reaches_the_server_as_in_chrome() {
    check("urlenc", CHROME_URLENC);
}

#[test]
fn a_multipart_post_form_reaches_the_server_as_in_chrome() {
    check("multipart", CHROME_MULTIPART);
}

#[test]
fn a_text_plain_post_form_reaches_the_server_as_in_chrome() {
    check("textplain", CHROME_TEXTPLAIN);
}

#[test]
fn a_post_redirected_by_301_reaches_the_server_as_in_chrome() {
    check("301", CHROME_301);
}

#[test]
fn a_post_redirected_by_302_reaches_the_server_as_in_chrome() {
    check("302", CHROME_302);
}

#[test]
fn a_post_redirected_by_303_reaches_the_server_as_in_chrome() {
    check("303", CHROME_303);
}

#[test]
fn a_post_redirected_by_307_reaches_the_server_as_in_chrome() {
    check("307", CHROME_307);
}

#[test]
fn a_post_redirected_by_308_reaches_the_server_as_in_chrome() {
    check("308", CHROME_308);
}

/// The Origin the server saw on the request the redirect led to (`origin=` in the echo).
fn origin_after(case: &str) -> String {
    let port = serve();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 300, height: 200 }).expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let page = Url::parse(&format!("http://127.0.0.1:{port}/p/{case}")).unwrap();
    rt.block_on(engine.load_url(view, page)).expect("the form page loads");
    let next = engine.take_script_navigation(view).expect("the click on the submit button asked for a navigation");
    rt.block_on(engine.load_url(view, Url::parse(&next).unwrap())).expect("the submission loads");
    let got = engine
        .execute_script(view, "encodeURIComponent(document.getElementById('r') ? document.getElementById('r').textContent : 'NO ECHO PAGE')")
        .unwrap();
    let got = decode(got.trim_start_matches("String(\"").trim_end_matches("\")"));
    assert!(got.contains("path=/after"), "{case}: the redirect was not followed: {got}");
    got.lines().find_map(|l| l.strip_prefix("origin=")).unwrap_or("missing").to_string()
}

/// #1998 R2: a form POST navigation keeps no Origin past a 303, whether it posted to another origin
/// (a login to its auth host) or from a `no-referrer` page (`Origin: null` on the POST). Only a cors
/// request keeps it. Chrome 148: docs/diagnostics/2026-12-17/form-redirect-origin (`cross-303`,
/// `noref-same-303`).
#[test]
fn a_cross_origin_form_post_redirected_by_303_sends_no_origin() {
    assert_eq!(origin_after(&format!("cross303-{}", serve())), "None");
}

#[test]
fn a_no_referrer_form_post_redirected_by_303_sends_no_origin() {
    assert_eq!(origin_after("noref303"), "None");
}

// ---- An armed POST belongs to the one load it was armed for ---------------------------------
//
// The embedder navigates by URL, so the POST waits on the view for the load of exactly that URL.
// These pin that it cannot ride along on any other load of the same URL: a later reload, a link
// to it, a second form, a GET form to it, or a load after it expired. Run by the engine headless
// lib suite (`post_navigation` filter). The 10 s expiry is the bound for a navigation that never
// came (a cancelled one); a cancel does not clear it, because the embedder cancels the old
// load as it starts the submission.

struct Armed {
    engine: Engine,
    view: EngineViewId,
    rt: tokio::runtime::Runtime,
    port: u16,
    next: Url,
}

/// Loads `/p/urlenc`, whose click arms a POST to `/echo`, and takes the navigation.
fn armed() -> Armed {
    let port = serve();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 300, height: 200 }).expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut a = Armed { engine, view, rt, port, next: Url::parse("http://127.0.0.1:1/").unwrap() };
    a.get("/p/urlenc");
    a.next = Url::parse(&a.engine.take_script_navigation(view).expect("the click navigates")).unwrap();
    a
}

impl Armed {
    fn get(&mut self, path: &str) {
        let url = Url::parse(&format!("http://127.0.0.1:{}{path}", self.port)).unwrap();
        self.load(url);
    }
    fn load(&mut self, url: Url) {
        self.rt.block_on(self.engine.load_url(self.view, url)).expect("loads");
    }
    /// The first line of the echo page: `method=GET` or `method=POST`.
    fn method(&mut self) -> String {
        let got = self
            .engine
            .execute_script(self.view, "(document.getElementById('r') ? document.getElementById('r').textContent : 'none').split('\\n')[0]")
            .unwrap();
        got.trim_start_matches("String(\"").trim_end_matches("\")").to_string()
    }
}

#[test]
fn the_armed_post_is_sent_once_and_a_reload_of_its_url_is_a_get() {
    let mut a = armed();
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=POST", "the submission");
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET", "a reload or a link to the same URL");
}

#[test]
fn another_load_discards_the_armed_post() {
    let mut a = armed();
    a.get("/after");
    assert_eq!(a.method(), "method=GET");
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET", "the POST was for the load after the click, not a later one");
}

#[test]
fn a_second_form_replaces_the_first() {
    let mut a = armed();
    // Loading the second form's page discards the first POST; its own click arms its own.
    a.get("/p/multipart");
    let next = Url::parse(&a.engine.take_script_navigation(a.view).expect("the second click navigates")).unwrap();
    a.load(next);
    assert_eq!(a.method(), "method=POST");
    let got = a.engine.execute_script(a.view, "document.getElementById('r').textContent.split('\\n')[2]").unwrap();
    assert!(got.contains("content-type=multipart/form-data"), "the second form's own encoding: {got}");
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET", "and the first form's POST is gone");
}

#[test]
fn a_get_submission_to_the_same_url_clears_it() {
    let mut a = armed();
    let sub = rustkit_dom::forms::FormSubmission {
        url: a.next.to_string(),
        method: rustkit_dom::forms::FormMethod::Get,
        content_type: None,
        body: None,
        target: String::new(),
        rel: String::new(),
    };
    a.engine.arm_submission(a.view, sub);
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET");
}

#[test]
fn an_armed_post_expires() {
    let mut a = armed();
    let old = std::time::Instant::now().checked_sub(ARMED_POST_TTL + std::time::Duration::from_secs(1)).expect("an old instant");
    a.engine.views.get(&a.view).unwrap().armed_post.borrow_mut().as_mut().expect("armed").armed_at = old;
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET", "the navigation never came; a later link to the URL is not the submission");
}

/// Line `n` of the echo page (0: method, 2: content-type) after the page `case` submitted.
fn echo_line(case: &str, n: usize) -> String {
    let mut a = Armed { engine: Engine::new(EngineConfig::default()).expect("engine"), view: EngineViewId::new(), rt: tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(), port: serve(), next: Url::parse("http://127.0.0.1:1/").unwrap() };
    a.view = a.engine.create_headless_view(Bounds { x: 0, y: 0, width: 300, height: 200 }).expect("view");
    a.get(&format!("/p/{case}"));
    a.next = Url::parse(&a.engine.take_script_navigation(a.view).expect("the click navigates")).unwrap();
    a.load(a.next.clone());
    let got = a
        .engine
        .execute_script(a.view, &format!("document.getElementById('r').textContent.split('\\n')[{n}]"))
        .unwrap();
    got.trim_start_matches("String(\"").trim_end_matches("\")").to_string()
}

/// POST-NAVIGATION R2 (4): a submit button's formenctype overrides the form's enctype.
#[test]
fn a_submitters_formenctype_overrides_the_forms_enctype() {
    assert_eq!(echo_line("fencplain", 2), "content-type=text/plain");
    assert!(echo_line("fencmulti", 2).starts_with("content-type=multipart/form-data; boundary="), "multipart over text/plain");
}

/// POST-NAVIGATION R2 (1): the POST is for the very next navigation of the view. One that began
/// and ended elsewhere (a cancelled load, a tab or about page) leaves it dead, whatever the URL.
#[test]
fn a_navigation_that_began_in_between_kills_the_armed_post() {
    let mut a = armed();
    a.engine.begin_nav(a.view).expect("a navigation begins and never reaches a load");
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET", "Back to the URL within 10 s must not resubmit");
}

/// POST-NAVIGATION R2 (2): about:blank, the new tab page and the about pages load by `load_html`.
#[test]
fn a_page_loaded_from_html_kills_the_armed_post() {
    let mut a = armed();
    a.engine.load_html(a.view, "<html><body>about:blank</body></html>").expect("loads");
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET");
}

/// #1821 R1 (5): Engine::stop clears the armed POST, so safety does not rest on event order.
#[test]
fn stop_clears_the_armed_post() {
    let mut a = armed();
    a.engine.stop(a.view);
    assert!(a.engine.views.get(&a.view).unwrap().armed_post.borrow().is_none(), "armed after stop");
    a.load(a.next.clone());
    assert_eq!(a.method(), "method=GET");
}
