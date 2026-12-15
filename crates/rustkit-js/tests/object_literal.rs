//! Object literals (OBJ-LITERAL): a literal of plain `name: value` data
//! properties is created from a template of its final shape and its values
//! stored by slot. Every observable property of the result stays what the
//! per-property defines give: key order, a repeated key's first position and
//! last value, attributes, evaluation order, a throw part-way, a `yield`
//! inside, a later value that assigns a local an earlier value read (and
//! `x = { a: x }`, and one that assigns a different local than an earlier
//! value read), a repeated key whose kept value is read in place, a literal
//! past the one-opcode cap, a repeated key whose discarded value is in its TDZ, both `__proto__` forms (shorthand: an own property; string key:
//! the prototype), and the literals the template path declines (array-index
//! keys, `__proto__: v`, accessors, computed keys, spread).
//!
//! The expected text is Chrome for Testing 148.0.7778.216's result for the
//! same file (`object_literal_probe.js`), from
//! `tools/parity_oracle/object_literal_log.mjs`.
//! Runs in `cargo test -p rustkit-js` (CI and the batch gate).

use rustkit_js::{JsRuntime, JsValue};

const PROBE: &str = include_str!("object_literal_probe.js");

const EXPECTED: &str = r#"{"a":1,"b":2}|truetruetruetruetruetrue|a,b|{"a":3,"b":2}|{"x":7,"y":"y","z":8}|0,1,a|null|a|2|function|p,q,p2|{"p":3,"q":2}|mid|{"a":"A","b":2}|1498500|v,extra|true|f,g|1|{"a":1,"b":2}|{"a":{"b":{"c":1}}}|true|true|true|__proto__|5|null|a|{"a":1,"b":2,"c":2}|{"a":1}|{"prev":"undefined"}|{"a":1,"b":1,"c":2}|a,b|{"a":3,"b":0}|{"a":"k1","b":"k"}|ReferenceError|ReferenceError|old|{"a":1,"b":0,"c":9}|{"a":1,"b":5,"c":5}|{"l":1,"k":2}|{"a":1,"b":{"c":1,"d":4},"e":4}|{"a":2,"b":{"a":1}}|{"a":1,"b":1,"c":2,"d":2}|{"k":2,"m":2}|{"k":2,"m":5}|{"p0":2,"p1":1,"p2":1,"p3":1,"p4":1,"p5":1,"p6":1,"p7":1,"p8":1,"p9":1,"p10":1,"p11":1,"p12":1,"p13":1,"p14":1,"p15":1,"p16":2}"#;

#[test]
fn object_literals_keep_every_observable_property_of_the_per_property_defines() {
    let mut rt = JsRuntime::new().unwrap();
    match rt.evaluate_script(PROBE).unwrap() {
        JsValue::String(s) => assert_eq!(s, EXPECTED),
        other => panic!("{other:?}"),
    }
}

/// A literal's prototype is the `Object.prototype` of the realm it runs in,
/// in each realm and again after the other one ran (the template is per
/// realm, not one cached for whichever realm ran first).
#[test]
fn an_object_literal_takes_the_object_prototype_of_its_own_realm() {
    const MAKE: &str = "globalThis.mk = function () { return { k: 1, j: 2 }; };";
    let mut rt = JsRuntime::new().unwrap();
    let tag = |rt: &mut JsRuntime, src: &str| match rt.evaluate_script(src) {
        Ok(JsValue::String(s)) => s,
        other => panic!("{other:?}"),
    };
    rt.evaluate_script(&format!("Object.prototype.realmTag = 'A'; {MAKE}")).unwrap();
    assert_eq!(tag(&mut rt, "mk().realmTag + ({ k: 1, j: 2 }).realmTag"), "AA");

    let b = rt.create_realm().unwrap();
    let a = rt.enter_realm(b);
    rt.evaluate_script(&format!("Object.prototype.realmTag = 'B'; {MAKE}")).unwrap();
    assert_eq!(tag(&mut rt, "mk().realmTag + ({ k: 1, j: 2 }).realmTag"), "BB");

    rt.enter_realm(a);
    assert_eq!(tag(&mut rt, "mk().realmTag + ({ k: 1, j: 2 }).realmTag"), "AA");
}
