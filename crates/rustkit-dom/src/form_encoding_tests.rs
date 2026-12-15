//! POST-NAVIGATION: how a form's entry list becomes a request body. Expected bodies are Chrome for
//! Testing 148.0.7778.216's for the same controls (a data: page posting to a local echo server,
//! 2026-12-09; the captured output is in the PR). The entries are what the engine builds from
//! the page's controls: a text input whose name and value hold every character a serializer might
//! treat specially, a textarea with a lone CR, a lone LF and a CRLF, a checkbox and a radio (no
//! `value`, so "on").
//!
//! Runs in rustkit-dom's lib tests (`cargo test -p rustkit-dom --lib`).

use crate::forms::{FormDataEntry, FormDataValue, FormEnctype, FormMethod, FormState};

fn entry(name: &str, value: &str) -> FormDataEntry {
    FormDataEntry { name: name.into(), value: FormDataValue::String(value.into()) }
}

fn entries() -> Vec<FormDataEntry> {
    vec![
        entry("n~*!'() ,&=\u{e9}", "~*!'()-._ ,;:@/?#[]{}|^%+\"<>=&`\u{1F600} \u{e9}\u{4e2d}"),
        entry("t", "a\rb\nc\r\nd"),
        entry("c", "on"),
        entry("r", "on"),
    ]
}

fn body(enctype: FormEnctype) -> (String, Option<String>) {
    let state = FormState::new();
    state.set_action("/echo");
    state.set_method(FormMethod::Post);
    state.set_enctype(enctype);
    let sub = state.create_submission("http://127.0.0.1/p", &entries());
    (String::from_utf8(sub.body.expect("a POST has a body")).unwrap(), sub.content_type)
}

#[test]
fn urlencoded_is_the_form_serializer() {
    let (body, content_type) = body(FormEnctype::UrlEncoded);
    assert_eq!(content_type.as_deref(), Some("application/x-www-form-urlencoded"));
    assert_eq!(
        body,
        "n%7E*%21%27%28%29+%2C%26%3D%C3%A9=%7E*%21%27%28%29-._+%2C%3B%3A%40%2F%3F%23%5B%5D%7B%7D%7C%5E%25%2B%22%3C%3E%3D%26%60%F0%9F%98%80+%C3%A9%E4%B8%AD\
&t=a%0D%0Ab%0D%0Ac%0D%0Ad&c=on&r=on"
    );
}

#[test]
fn text_plain_ends_every_pair_with_crlf() {
    let (body, content_type) = body(FormEnctype::TextPlain);
    assert_eq!(content_type.as_deref(), Some("text/plain"));
    assert_eq!(
        body,
        "n~*!'() ,&=\u{e9}=~*!'()-._ ,;:@/?#[]{}|^%+\"<>=&`\u{1F600} \u{e9}\u{4e2d}\r\nt=a\r\nb\r\nc\r\nd\r\nc=on\r\nr=on\r\n"
    );
}

#[test]
fn multipart_normalizes_newlines() {
    let (body, content_type) = body(FormEnctype::MultipartFormData);
    let content_type = content_type.expect("a content type");
    let boundary = content_type.strip_prefix("multipart/form-data; boundary=").expect("a boundary");
    assert_eq!(
        body.replace(boundary, "BOUNDARY"),
        "--BOUNDARY\r\nContent-Disposition: form-data; name=\"n~*!'() ,&=\u{e9}\"\r\n\r\n~*!'()-._ ,;:@/?#[]{}|^%+\"<>=&`\u{1F600} \u{e9}\u{4e2d}\r\n\
--BOUNDARY\r\nContent-Disposition: form-data; name=\"t\"\r\n\r\na\r\nb\r\nc\r\nd\r\n\
--BOUNDARY\r\nContent-Disposition: form-data; name=\"c\"\r\n\r\non\r\n\
--BOUNDARY\r\nContent-Disposition: form-data; name=\"r\"\r\n\r\non\r\n--BOUNDARY--\r\n"
    );
}

/// A GET's query is the same serializer (Chrome 148, a data: page submitting a GET form to the echo server: `?q=a+b%7E&t=x%0D%0Ay`).
#[test]
fn a_get_query_uses_the_same_serializer() {
    let state = FormState::new();
    state.set_action("/s");
    let sub = state.create_submission("http://127.0.0.1/p", &[entry("q", "a b~"), entry("t", "x\ny")]);
    assert_eq!(sub.url, "http://127.0.0.1/s?q=a+b%7E&t=x%0D%0Ay");
}

/// POST-NAVIGATION R2 (3), Chrome 148 (a data: page posting to the echo server): a multipart
/// field name has `"` as %22 and CR and LF as %0D and %0A (after newline normalization), and the
/// boundary is fresh for every submission and appears nowhere in the content.
#[test]
fn multipart_escapes_names_and_uses_a_random_boundary() {
    let post = |name: &str| {
        let state = FormState::new();
        state.set_action("/echo");
        state.set_method(FormMethod::Post);
        state.set_enctype(FormEnctype::MultipartFormData);
        let sub = state.create_submission("http://127.0.0.1/p", &[entry(name, "v")]);
        let content_type = sub.content_type.expect("a content type");
        let boundary = content_type.strip_prefix("multipart/form-data; boundary=").expect("a boundary").to_string();
        (boundary, String::from_utf8(sub.body.expect("a body")).unwrap())
    };
    let (b1, body) = post("a\"b\n\rc%d");
    assert_eq!(
        body.replace(&b1, "BOUNDARY"),
        "--BOUNDARY\r\nContent-Disposition: form-data; name=\"a%22b%0D%0A%0D%0Ac%d\"\r\n\r\nv\r\n--BOUNDARY--\r\n"
    );
    let (b2, _) = post("x");
    assert_ne!(b1, b2, "a boundary per submission");
    // Chrome sends `----WebKitFormBoundary` and 16 random alphanumerics.
    let tail = b1.strip_prefix("----WebKitFormBoundary").unwrap_or_else(|| panic!("the prefix: {b1}"));
    assert!(tail.len() == 16 && tail.bytes().all(|c| c.is_ascii_alphanumeric()), "16 alphanumerics: {b1}");
}
