//! INLINE-CACHE (#1532 R1, Atlas): a read site cached on a prototype HOLDER in dictionary mode (a
//! unique shape, which takes a new property in place at the same address) must still read the
//! property's current value after every kind of change to that prototype: a property added in
//! place, one deleted before it (its slot moves), its value set, an earlier property turned into
//! an accessor (slots after it move), and the property itself turned into an accessor. Likewise for
//! a receiver in dictionary mode with an own slot, and for a built-in prototype (`Array.prototype`
//! is unique from realm setup). Runs in rustkit-js's integration tests (CI and the batch suites).

use rustkit_js::{JsRuntime, JsValue};

fn run(script: &str) -> String {
    let mut rt = JsRuntime::new().unwrap();
    match rt.evaluate_script(script) {
        Ok(JsValue::String(s)) => s,
        other => format!("{other:?}"),
    }
}

/// Reads `o.x` three times after each step (the first may miss and refill, the rest hit).
const READ: &str = "function f(o) { return o.x }\
    function read(o) { var a = f(o), b = f(o), c = f(o); return a === b && b === c ? String(a) : a + '/' + b + '/' + c }";

#[test]
fn a_dictionary_mode_prototype_holder_reads_the_current_value_after_each_change() {
    // 1100 properties: past 1024 transitions a shape turns unique (dictionary mode).
    let got = run(&format!(
        "{READ}; var p = {{}}; for (var i = 0; i < 1100; i++) p['k' + i] = i; p.x = 10;\
         var o = Object.create(p), out = [read(o)];\
         p.added = 1; out.push(read(o));\
         delete p.k0; out.push(read(o));\
         p.x = 20; out.push(read(o));\
         Object.defineProperty(p, 'k5', {{ get: function () {{ return 5 }}, configurable: true }}); out.push(read(o));\
         Object.defineProperty(p, 'x', {{ get: function () {{ return 30 }}, configurable: true }}); out.push(read(o));\
         Object.defineProperty(o, 'x', {{ value: 40, writable: true }}); out.push(read(o));\
         out.join(',')"
    ));
    assert_eq!(got, "10,10,10,20,20,30,40");
}

#[test]
fn a_dictionary_mode_receiver_reads_its_own_current_value_after_each_change() {
    let got = run(&format!(
        "{READ}; var q = {{}}; for (var i = 0; i < 1100; i++) q['k' + i] = i; q.x = 10;\
         var out = [read(q)];\
         q.added = 1; out.push(read(q));\
         delete q.k0; out.push(read(q));\
         q.x = 20; out.push(read(q));\
         Object.defineProperty(q, 'k5', {{ get: function () {{ return 5 }}, configurable: true }}); out.push(read(q));\
         Object.defineProperty(q, 'x', {{ get: function () {{ return 30 }}, configurable: true }}); out.push(read(q));\
         delete q.x; out.push(read(q));\
         out.join(',')"
    ));
    assert_eq!(got, "10,10,10,20,20,30,undefined");
}

#[test]
fn a_builtin_prototype_holder_reads_the_current_method_after_each_change() {
    // `a.x` on an array is a prototype read with Array.prototype (unique) as the holder.
    let got = run(&format!(
        "{READ}; Array.prototype.x = 'one'; var a = [], out = [read(a)];\
         Array.prototype.added = 1; out.push(read(a));\
         delete Array.prototype.concat; out.push(read(a));\
         Array.prototype.x = 'two'; out.push(read(a));\
         Object.defineProperty(Array.prototype, 'map', {{ get: function () {{ return 0 }}, configurable: true }}); out.push(read(a));\
         Object.defineProperty(Array.prototype, 'x', {{ get: function () {{ return 'three' }}, configurable: true }}); out.push(read(a));\
         delete Array.prototype.x; out.push(read(a));\
         out.join(',')"
    ));
    assert_eq!(got, "one,one,one,two,two,three,undefined");
}
