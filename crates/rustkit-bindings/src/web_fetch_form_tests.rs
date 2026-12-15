//! FETCH-FORMDATA-CONTENT-TYPE: a FormData body gets
//! `multipart/form-data; boundary=...` whose boundary is the body's, on
//! fetch, Request and Response, at construction. RustKit sent none, so a
//! server could not parse the parts (logins and comments posted by fetch);
//! XHR already sent it. Expected values are Chromium 143's (Playwright's
//! build; Chrome 148 is not on this machine), loopback, 2026-12-09:
//!
//! - fetch(url, {method: 'POST', body: fd}), fetch(new Request(.., {body: fd}))
//!   and sendBeacon(url, fd) send
//!   `multipart/form-data; boundary=----WebKitFormBoundary<16>`, and the body
//!   starts `------WebKitFormBoundary<16>\r\n` (the same boundary).
//! - `new Request(.., {body: fd}).headers.get('content-type')` and
//!   `new Response(fd).headers.get(...)` are that type at once.
//! - URLSearchParams: `application/x-www-form-urlencoded;charset=UTF-8`.
//! - A Blob of type application/json: `application/json` at once.
//! - A content-type the page set wins (`text/x-mine`).

use super::*;
use crate::net_bridge::NetRequest;

fn bindings() -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_location(&url::Url::parse("http://site.test/dir/page.html").unwrap()).unwrap();
    b.enable_net_bridge().unwrap();
    b
}

fn ev(b: &DomBindings, script: &str) -> String {
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        JsValue::Boolean(x) => x.to_string(),
        JsValue::Null => "null".into(),
        other => format!("{other:?}"),
    }
}

fn unb64(s: &str) -> Vec<u8> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        acc = acc << 6 | T.iter().position(|t| *t == c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn content_type(r: &NetRequest) -> Option<String> {
    r.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.clone())
}

const FORM: &str = "var fd = new FormData(); fd.append('a', '1'); fd.append('f', new Blob(['xy'], { type: 'text/plain' }), 'f.txt');";

/// The request's Content-Type names a boundary, and the body is framed by it.
fn assert_multipart(r: &NetRequest) {
    let ct = content_type(r).unwrap_or_else(|| panic!("{}: no content-type", r.url));
    let boundary = ct.strip_prefix("multipart/form-data; boundary=").unwrap_or_else(|| panic!("{}: {ct}", r.url));
    let body = String::from_utf8(unb64(r.body_b64.as_deref().unwrap_or(""))).unwrap();
    assert!(body.starts_with(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n")), "{}: {body:?}", r.url);
    assert!(body.contains("filename=\"f.txt\"\r\nContent-Type: text/plain\r\n\r\nxy\r\n"), "{}: {body:?}", r.url);
    assert!(body.ends_with(&format!("--{boundary}--\r\n")), "{}: {body:?}", r.url);
}

#[test]
fn fetch_with_a_form_data_body_sends_multipart_with_its_boundary() {
    let b = bindings();
    b.evaluate(&format!(
        "{FORM} fetch('/p?fetch', {{ method: 'POST', body: fd }});\
         fetch(new Request('/p?request', {{ method: 'POST', body: fd }}));"
    ))
    .unwrap();
    b.run_jobs().unwrap();
    let reqs = b.take_net_requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    for r in &reqs {
        assert_multipart(r);
    }
}

#[test]
fn a_request_or_response_shows_its_body_type_at_once() {
    let b = bindings();
    let got = ev(
        &b,
        &format!(
            "{FORM} var q = new URLSearchParams('a=1&b=2'), out = [];\
             out.push(new Request('/r', {{ method: 'POST', body: fd }}).headers.get('content-type'));\
             out.push(new Response(fd).headers.get('content-type'));\
             out.push(new Request('/r', {{ method: 'POST', body: q }}).headers.get('content-type'));\
             out.push(new Request('/r', {{ method: 'POST', body: new Blob(['x'], {{ type: 'application/json' }}) }}).headers.get('content-type'));\
             out.push(new Request('/r', {{ method: 'POST', body: fd, headers: {{ 'content-type': 'text/x-mine' }} }}).headers.get('content-type'));\
             out.map(function (t) {{ return String(t).replace(/boundary=.*/, 'boundary=B'); }}).join(' | ')"
        ),
    );
    assert_eq!(
        got,
        "multipart/form-data; boundary=B | multipart/form-data; boundary=B | \
         application/x-www-form-urlencoded;charset=UTF-8 | application/json | text/x-mine"
    );
}

/// The boundary a Request shows is the one its body is sent with.
#[test]
fn the_boundary_a_request_shows_is_the_one_it_sends() {
    let b = bindings();
    let shown = ev(&b, &format!("{FORM} var r = new Request('/p', {{ method: 'POST', body: fd }}); fetch(r); r.headers.get('content-type')"));
    b.run_jobs().unwrap();
    let r = b.take_net_requests().remove(0);
    assert_eq!(content_type(&r).as_deref(), Some(shown.as_str()));
    assert_multipart(&r);
}

#[test]
fn fetch_with_url_search_params_sends_form_urlencoded() {
    let b = bindings();
    b.evaluate("fetch('/q', { method: 'POST', body: new URLSearchParams('a=1&b=2') });").unwrap();
    b.run_jobs().unwrap();
    let r = b.take_net_requests().remove(0);
    assert_eq!(content_type(&r).as_deref(), Some("application/x-www-form-urlencoded;charset=UTF-8"));
    assert_eq!(unb64(r.body_b64.as_deref().unwrap()), b"a=1&b=2");
}
