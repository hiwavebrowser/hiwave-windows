//! A structured clone copies own properties as own properties, whatever their names (HTML 2.7.3, CreateDataProperty):
//! an own `__proto__` key stays a key of the clone and does not set its prototype, and an Error whose `name` is
//! an Object.prototype member clones as a plain Error. `history.state` and `postMessage` clone through the same
//! routine (web_blob.js). Expected values are the spec's and Chrome's; run by the `rustkit-bindings` unit suite
//! (`cargo test -p rustkit-bindings --lib structured_clone_key_tests`).
use super::*;

fn ev(script: &str) -> String {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    }
}

const OWN_PROTO: &str = "JSON.parse('{\"__proto__\": {\"polluted\": 1}, \"a\": 2}')";

/// The clone has an own `__proto__` key holding a copy, `Object.prototype` as its prototype, and nothing inherited.
#[test]
fn structured_clone_keeps_an_own_proto_key_as_a_key() {
    let got = ev(&format!(
        "var src = {OWN_PROTO}, c = structuredClone(src); \
         [Object.keys(c).join(), Object.getPrototypeOf(c) === Object.prototype, String(c.polluted), \
          Object.getOwnPropertyDescriptor(c, '__proto__').value.polluted, c.a].join('|')"
    ));
    assert_eq!(got, "__proto__,a|true|undefined|1|2");
}

/// The same inside an array's extra properties and a nested object.
#[test]
fn structured_clone_keeps_a_nested_own_proto_key() {
    let got = ev(&format!(
        "var arr = [1]; Object.defineProperty(arr, '__proto__', {{ value: 5, enumerable: true, configurable: true, writable: true }}); \
         var c = structuredClone({{ n: {OWN_PROTO}, arr: arr }}); \
         [Object.getPrototypeOf(c.n) === Object.prototype, Object.keys(c.n).join(), Array.isArray(c.arr), \
          Object.getPrototypeOf(c.arr) === Array.prototype, Object.getOwnPropertyDescriptor(c.arr, '__proto__').value].join('|')"
    ));
    assert_eq!(got, "true|__proto__,a|true|true|5");
}

/// `history.state` is a structured clone of what was pushed.
#[test]
fn history_state_keeps_an_own_proto_key_as_a_key() {
    let got = ev(&format!(
        "history.replaceState({OWN_PROTO}, ''); var s = history.state; \
         [Object.getPrototypeOf(s) === Object.prototype, Object.keys(s).join(), String(s.polluted)].join('|')"
    ));
    assert_eq!(got, "true|__proto__,a|undefined");
}

/// An Error named like an Object.prototype member clones as an Error (unknown names become `Error`), not a call
/// of the inherited function with `new`.
#[test]
fn structured_clone_of_an_error_named_like_an_object_prototype_member() {
    let got = ev("['constructor', 'toString', '__proto__', 'hasOwnProperty', 'valueOf'].map(function (n) { \
           var e = new Error('m'); e.name = n; \
           try { var c = structuredClone(e); return (c instanceof Error) + ':' + c.message; } catch (x) { return 'THROW ' + x.name; } }).join('|')");
    assert_eq!(got, "true:m|true:m|true:m|true:m|true:m");
}

/// `postMessage` data (a MessagePort's) shares the routine: an own `__proto__` key arrives as a key.
#[test]
fn message_port_data_keeps_an_own_proto_key_as_a_key() {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    b.evaluate(&format!(
        "var ch = new MessageChannel(); globalThis.__got = 'none';          ch.port1.onmessage = function (e) {{ var d = e.data;            globalThis.__got = [Object.getPrototypeOf(d) === Object.prototype, Object.keys(d).join(), String(d.polluted)].join('|'); }};          ch.port2.postMessage({OWN_PROTO}); 0"
    ))
    .unwrap();
    b.run_timers(0, 1_000).unwrap();
    match b.evaluate("globalThis.__got").unwrap() {
        JsValue::String(s) => assert_eq!(s, "true|__proto__,a|undefined"),
        other => panic!("{other:?}"),
    }
}

/// A page that replaces the globals the clone uses does not change what it copies.
#[test]
fn structured_clone_does_not_depend_on_page_replaceable_globals() {
    let got = ev(&format!(
        "Object.defineProperty = function () {{ throw new Error('page'); }};          Object.prototype.hasOwnProperty = function () {{ return true; }};          var e = new Error('m'); e.name = 'TypeError'; var src = {OWN_PROTO}, c = structuredClone(src), ce = structuredClone(e);          [Object.keys(c).join(), Object.getPrototypeOf(c) === Object.prototype, ce instanceof TypeError].join('|')"
    ));
    assert_eq!(got, "__proto__,a|true|true");
}
