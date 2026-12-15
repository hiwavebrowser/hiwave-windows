//! INLINE-CACHE (S0-3), HIWAVE PATCH (ic-mono-write): what a warm write site must still do. Values
//! from Chrome for Testing 148.0.7778.216 (headless shell, a Linux lane machine). Runs in `cargo test -p rustkit-js`.

use rustkit_js::{JsRuntime, JsValue};

fn s(rt: &mut JsRuntime, src: &str) -> String {
    match rt.evaluate_script(src).unwrap() {
        JsValue::String(s) => s,
        other => panic!("{src}: {other:?}"),
    }
}

/// After the site is warm on a shape: the same shape keeps writing; a frozen object, a property made
/// read-only, a setter defined in its place, a non-extensible object and a Proxy each answer as
/// [[Set]] does; sloppy writes fail silently, a strict one throws.
#[test]
fn a_warm_write_site_still_answers_what_set_does() {
    let mut rt = JsRuntime::new().unwrap();
    let got = s(
        &mut rt,
        "var w = function (o, v) { o.x = v; return o.x };\
         var ws = function (o, v) { 'use strict'; o.x = v; return o.x };\
         var out = []; var a = { x: 0, y: 0 };\
         for (var i = 0; i < 5; i++) w(a, i);\
         out.push(w(a, 7));\
         var b = { x: 0, y: 0 }; out.push(w(b, 8));\
         var f = { x: 0, y: 0 }; w(f, 1); Object.freeze(f); out.push(w(f, 9));\
         var r = { x: 0, y: 0 }; w(r, 1); Object.defineProperty(r, 'x', { writable: false }); out.push(w(r, 9));\
         var seen = []; var g = { x: 0, y: 0 }; w(g, 1); Object.defineProperty(g, 'x', { set: function (v) { seen.push(v) }, get: function () { return 'got' }, configurable: true }); out.push(w(g, 5)); out.push(seen.join(''));\
         var n = { x: 0, y: 0 }; w(n, 1); Object.preventExtensions(n); out.push(w(n, 6));\
         var log = []; var p = new Proxy({ x: 0, y: 0 }, { set: function (t, k, v) { log.push(k + '=' + v); t[k] = v; return true } }); out.push(w(p, 4)); out.push(log.join(''));\
         var sf = { x: 0, y: 0 }; for (var i = 0; i < 5; i++) ws(sf, i); Object.freeze(sf);\
         try { ws(sf, 3); out.push('no throw') } catch (e) { out.push(e instanceof TypeError ? 'TypeError' : String(e)) }\
         out.join(',')",
    );
    assert_eq!(got, "7,8,1,1,got,5,6,4,x=4,TypeError");
}
