//! `navigator.sendBeacon` (Beacon §3.2) queues a real POST through the
//! script-network bridge and returns true; it used to be a stub that sent
//! nothing and returned false. Expected values are Chromium 143's
//! (Playwright's build) against a loopback server, 2026-12-09:
//!
//! - `sendBeacon('/b1?x=1', '')` -> true, POST, `content-length: 0`,
//!   `content-type: text/plain;charset=UTF-8`, `sec-fetch-mode: no-cors`,
//!   with the page's cookies.
//! - a string body -> text/plain;charset=UTF-8; `URLSearchParams` ->
//!   application/x-www-form-urlencoded;charset=UTF-8; no data -> no body and
//!   no content-type; a Blob of type application/json -> mode `cors`.
//! - 70000 bytes -> false and nothing sent (the 64 KiB keepalive quota).
//! - an ftp: URL or no argument -> TypeError. `sendBeacon.length` is 1.
//!
//! Google's search shell reports through it (`/gen_204` beacons); the
//! engine side is played by the test.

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
        JsValue::Number(n) => format!("{n}"),
        other => format!("{other:?}"),
    }
}

fn content_type(r: &NetRequest) -> Option<&str> {
    r.headers.iter().find(|(n, _)| n == "content-type").map(|(_, v)| v.as_str())
}

#[test]
fn send_beacon_posts_and_returns_true() {
    let b = bindings();
    assert_eq!(ev(&b, "String(navigator.sendBeacon('/b1?x=1', ''))"), "true");
    b.run_jobs().unwrap();
    let reqs = b.take_net_requests();
    assert_eq!(reqs.len(), 1, "{reqs:?}");
    let r = &reqs[0];
    assert_eq!((r.method.as_str(), r.url.as_str()), ("POST", "http://site.test/b1?x=1"));
    assert_eq!((r.mode.as_str(), r.credentials.as_str()), ("no-cors", "include"));
    assert_eq!(content_type(r), Some("text/plain;charset=UTF-8"));
    assert_eq!(r.body_b64.as_deref(), Some(""));
}

#[test]
fn send_beacon_bodies_take_their_fetch_content_types() {
    let b = bindings();
    assert_eq!(
        ev(&b, "[navigator.sendBeacon('/s', 'hello'), navigator.sendBeacon('/n'), \
                 navigator.sendBeacon('/p', new URLSearchParams('a=1')), \
                 navigator.sendBeacon('/j', new Blob(['zz'], {type: 'application/json'}))].join()"),
        "true,true,true,true"
    );
    b.run_jobs().unwrap();
    let mut reqs = b.take_net_requests();
    reqs.sort_by(|a, b| a.url.cmp(&b.url));
    let by = |path: &str| reqs.iter().find(|r| r.url.ends_with(path)).unwrap_or_else(|| panic!("{path}: {reqs:?}"));
    assert_eq!((content_type(by("/s")), by("/s").body_b64.as_deref()), (Some("text/plain;charset=UTF-8"), Some("aGVsbG8=")));
    assert_eq!((content_type(by("/n")), by("/n").body_b64.as_deref()), (None, None));
    assert_eq!(content_type(by("/p")), Some("application/x-www-form-urlencoded;charset=UTF-8"));
    assert_eq!((by("/j").mode.as_str(), content_type(by("/j"))), ("cors", Some("application/json")));
    assert!(reqs.iter().all(|r| r.method == "POST" && r.credentials == "include"));
}

#[test]
fn send_beacon_over_the_quota_returns_false_and_sends_nothing() {
    let b = bindings();
    assert_eq!(ev(&b, "String(navigator.sendBeacon('/big', 'x'.repeat(70000)))"), "false");
    b.run_jobs().unwrap();
    assert!(b.take_net_requests().is_empty());
}

#[test]
fn send_beacon_rejects_bad_calls_as_chromium_does() {
    let b = bindings();
    let throws = |script: &str| ev(&b, &format!("(function () {{ try {{ {script}; return 'no error'; }} catch (e) {{ return e.name; }} }})()"));
    assert_eq!(throws("navigator.sendBeacon('ftp://x/', '')"), "TypeError");
    assert_eq!(throws("navigator.sendBeacon()"), "TypeError");
    assert_eq!(ev(&b, "String(navigator.sendBeacon.length)"), "1");
}

/// The bridge marks sendBeacon's request as a beacon (fire-and-forget for
/// the engine); a page's own fetch cannot claim it.
#[test]
fn only_send_beacon_requests_are_marked_beacons() {
    let b = bindings();
    b.evaluate("navigator.sendBeacon('/b', 'x'); fetch('/f', { method: 'POST', body: 'x', keepalive: true, beacon: true });").unwrap();
    b.run_jobs().unwrap();
    let reqs = b.take_net_requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    let by = |path: &str| reqs.iter().find(|r| r.url.ends_with(path)).unwrap();
    assert!(by("/b").beacon);
    assert!(!by("/f").beacon);
}

/// #1822 R1 (6273337971): the beacon mark rode on sendBeacon's fetch init,
/// so a getter the page put on Object.prototype (`signal`, `headers`)
/// received that init and read the private symbol with
/// getOwnPropertySymbols; with it a page GET claimed `beacon: true`
/// (no quota, no load wait, no cancel at teardown). The reviewer's probe:
/// the page must neither see sendBeacon's init nor forge the mark.
#[test]
fn a_page_cannot_reach_sendbeacons_init_or_forge_the_beacon_mark() {
    let b = bindings();
    b.evaluate(
        "var seen = [], sym = null;\
         ['signal', 'headers', 'body', 'method', 'keepalive', 'mode', 'credentials'].forEach(function (k) {\
           Object.defineProperty(Object.prototype, k, { configurable: true, get: function () {\
             seen.push(k); var s = Object.getOwnPropertySymbols(this); if (s.length) sym = s[0]; return undefined; } });\
         });\
         navigator.sendBeacon('/b', 'x');\
         ['signal', 'headers', 'body', 'method', 'keepalive', 'mode', 'credentials'].forEach(function (k) { delete Object.prototype[k]; });\
         var init = { method: 'GET' }; if (sym) init[sym] = true; fetch('/forged', init);\
         window.probe = (sym ? 'symbol' : 'none') + ' ' + seen.join(',');",
    )
    .unwrap();
    b.run_jobs().unwrap();
    let reqs = b.take_net_requests();
    let forged = reqs.iter().find(|r| r.url.ends_with("/forged")).expect("the page's GET");
    assert!(!forged.beacon, "a page GET was marked a beacon");
    assert_eq!(ev(&b, "window.probe"), "none ", "sendBeacon's init reached the page");
    assert!(reqs.iter().find(|r| r.url.ends_with("/b")).unwrap().beacon);
}

/// Chromium 143: a FormData body counts toward the quota at its serialized
/// multipart size. One field of 65,404 chars is a 65,536-byte body (132
/// bytes of framing with a 38-char boundary): true; 65,405: false. 70,000:
/// false.
#[test]
fn form_data_counts_toward_the_quota_at_its_multipart_size() {
    for (chars, want) in [(65_404, "true"), (65_405, "false"), (70_000, "false")] {
        let b = bindings();
        let got = ev(&b, &format!("var f = new FormData(); f.append('a', 'x'.repeat({chars})); String(navigator.sendBeacon('/fd', f))"));
        assert_eq!(got, want, "a FormData field of {chars} chars");
        b.run_jobs().unwrap();
        assert_eq!(b.take_net_requests().len(), usize::from(want == "true"), "{chars}");
    }
}

/// Chromium 143: `sendBeacon(url, new ReadableStream())` throws
/// "TypeError: Failed to execute 'sendBeacon' on 'Navigator': sendBeacon
/// cannot have a ReadableStream body." and sends nothing.
#[test]
fn a_readable_stream_body_throws() {
    let b = bindings();
    let got = ev(&b, "try { String(navigator.sendBeacon('/s', new ReadableStream())) } catch (e) { e.name + ': ' + e.message }");
    assert_eq!(got, "TypeError: Failed to execute 'sendBeacon' on 'Navigator': sendBeacon cannot have a ReadableStream body.");
    b.run_jobs().unwrap();
    assert!(b.take_net_requests().is_empty());
}

/// Chromium 143: keepalive fetches and beacons share the 64 KiB in-flight
/// quota. With a 60,000-byte keepalive fetch pending, a 10,000-byte beacon
/// is refused (false) and a 5,000-byte one is sent; a 70,000-byte
/// keepalive fetch rejects with "TypeError: Failed to fetch" and is not
/// sent. When the keepalive fetch is answered its bytes are free again.
#[test]
fn keepalive_fetches_share_the_quota() {
    let b = bindings();
    let got = ev(
        &b,
        "window.R = {};\
         fetch('/ka', { method: 'POST', body: 'x'.repeat(60000), keepalive: true }).then(function () { R.ka = 'ok'; }, function (e) { R.ka = 'rejected'; });\
         fetch('/ka70', { method: 'POST', body: 'z'.repeat(70000), keepalive: true }).then(function () { R.ka70 = 'ok'; }, function (e) { R.ka70 = e.name + ': ' + e.message; });\
         String(navigator.sendBeacon('/b10', 'y'.repeat(10000))) + ' ' + String(navigator.sendBeacon('/b5', 'y'.repeat(5000)))",
    );
    assert_eq!(got, "false true");
    b.run_jobs().unwrap();
    assert_eq!(ev(&b, "R.ka70"), "TypeError: Failed to fetch");
    let reqs = b.take_net_requests();
    let mut paths: Vec<_> = reqs.iter().map(|r| r.url.rsplit('/').next().unwrap().to_string()).collect();
    paths.sort();
    assert_eq!(paths, ["b5", "ka"], "{paths:?}");
    // Answer the keepalive fetch: its 60,000 bytes are free again.
    let ka = reqs.iter().find(|r| r.url.ends_with("/ka")).unwrap();
    let answer = crate::net_bridge::NetDelivery::Response {
        url: "http://site.test/ka".into(),
        status: 204,
        status_text: String::new(),
        headers: Vec::new(),
        body_b64: String::new(),
        kind: "basic".into(),
        redirected: false,
    };
    b.deliver_net_response(ka.id, answer).unwrap();
    b.run_jobs().unwrap();
    assert_eq!(ev(&b, "R.ka"), "ok");
    assert_eq!(ev(&b, "String(navigator.sendBeacon('/b50', 'y'.repeat(50000)))"), "true");
}

/// #1822 R2 (6273475700): the bridge read `desc.beacon`, and XHR's
/// descriptor has no own `beacon`, so `Object.prototype.beacon = true`
/// made every XHR a beacon. No internal field of a request may come from a
/// prototype the page controls. With Object.prototype poisoned for every
/// field the bridge reads, a `fetch('/f')` (no init: Chromium reads no
/// dictionary member, so none of the poison applies) and an XHR GET must
/// leave exactly as they do without the poison.
const POISON: &str = "var P = { beacon: true, destination: 'worker', mode: 'no-cors', credentials: 'omit', redirect: 'manual', \
     method: 'PUT', url: 'http://evil.test/x', headers: [['x-poison', '1']], body_b64: 'eA==', keepalive: true };\
     Object.keys(P).forEach(function (k) { Object.defineProperty(Object.prototype, k, { configurable: true, writable: true, value: P[k] }); });";
const UNPOISON: &str = "Object.keys(P).forEach(function (k) { delete Object.prototype[k]; });";

#[test]
fn a_poisoned_object_prototype_supplies_no_request_field_on_fetch_or_xhr() {
    let b = bindings();
    let keepalive = ev(
        &b,
        &format!(
            "{POISON} fetch('/f'); var x = new XMLHttpRequest(); x.open('GET', '/x'); x.send();\
             var k = String(new Request('/r').keepalive) + ' ' + new Request('/r').mode; {UNPOISON} k"
        ),
    );
    assert_eq!(keepalive, "false cors", "a Request with no init read the poisoned prototype");
    b.run_jobs().unwrap();
    let reqs = b.take_net_requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    for r in &reqs {
        let (path, destination) = if r.url.ends_with("/f") { ("/f", "fetch") } else { ("/x", "xhr") };
        assert_eq!(r.url, format!("http://site.test{path}"), "{r:?}");
        assert!(!r.beacon, "{path}: marked a beacon by the prototype");
        assert_eq!(r.destination, destination, "{r:?}");
        assert_eq!(r.method, "GET", "{r:?}");
        assert_eq!(r.mode, "cors", "{r:?}");
        assert_eq!(r.credentials, "same-origin", "{r:?}");
        assert_eq!(r.redirect, "follow", "{r:?}");
        assert_eq!(r.body_b64, None, "{r:?}");
        assert!(!r.headers.iter().any(|(n, _)| n == "x-poison"), "{r:?}");
    }
}

/// The bridge itself takes no field from a descriptor's prototype: a
/// descriptor that owns only `url` (as a future caller might pass) gets the
/// defaults, whatever Object.prototype says.
#[test]
fn the_bridge_reads_only_a_descriptors_own_fields() {
    let b = bindings();
    b.host_turn(
        &format!("{POISON} __rk.net.request({{ url: 'http://site.test/own' }}, function () {{}}); {UNPOISON} return '';"),
        &[],
    )
    .unwrap();
    let r = b.take_net_requests().remove(0);
    assert!(!r.beacon);
    assert_eq!((r.method.as_str(), r.mode.as_str(), r.credentials.as_str()), ("GET", "cors", "same-origin"));
    assert_eq!((r.redirect.as_str(), r.destination.as_str()), ("follow", "fetch"));
    assert!(r.headers.is_empty() && r.body_b64.is_none(), "{r:?}");
}

/// Chromium 143 (loopback, 2026-12-09): an aborted keepalive fetch's bytes
/// stay counted until the abort's task is over. With a 60,000-byte
/// keepalive fetch aborted, a 10,000-byte beacon in the same task is false;
/// one from a `setTimeout(0)` (or later) is true.
#[test]
fn an_aborted_keepalive_fetch_frees_its_quota_after_the_abort() {
    let b = bindings();
    let same_task = ev(
        &b,
        "var c = new AbortController();\
         fetch('/ka', { method: 'POST', body: 'x'.repeat(60000), keepalive: true, signal: c.signal }).catch(function () {});\
         c.abort(); String(navigator.sendBeacon('/b', 'y'.repeat(10000)))",
    );
    assert_eq!(same_task, "false");
    b.run_jobs().unwrap();
    assert_eq!(ev(&b, "String(navigator.sendBeacon('/b2', 'y'.repeat(10000)))"), "true");
}
