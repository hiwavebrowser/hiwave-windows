//! REALM-LEAK-FIX: a dropped realm is collected (MEM-SPEEDO).
//!
//! An iframe's document gets a realm of the page's runtime
//! (`JsRuntime::create_realm`); when the frame goes, the realm is dropped
//! (`drop_realm`) and the next collection should free it: its global, its
//! intrinsics and every native registered in it. Before this fix no realm a
//! runtime made was ever freed: Boa's root shape caches each prototype
//! change in a table whose key is the prototype itself, held strongly, and
//! every new realm's intrinsics put their prototypes there
//! (docs/diagnostics/2026-11-30/mem_speedo/). Speedometer's twenty workload
//! frames stayed alive to the end of the run, one iteration after another.
//!
//! The probe: a native registered in the realm owns an `Rc` token. The
//! token is dropped only when the native's function object is, i.e. when
//! the realm is collected.
//!
//! Runs in `cargo test -p rustkit-js` (CI and the batch gate).

use rustkit_js::{JsRuntime, JsValue, RealmId};
use std::rc::{Rc, Weak};

/// Make a realm, give it a native owning a token, run `script` in it, and
/// return the realm and a weak handle to the token.
fn realm_with_token(rt: &mut JsRuntime, script: &str) -> (RealmId, Weak<()>) {
    let realm = rt.create_realm().expect("realm");
    let outer = rt.enter_realm(realm);
    let token = Rc::new(());
    let probe = Rc::downgrade(&token);
    rt.register_host_function(
        "__realmToken",
        0,
        Box::new(move |_| {
            let _ = &token;
            JsValue::Undefined
        }),
    )
    .expect("native");
    rt.evaluate_script(script).expect("script");
    rt.enter_realm(outer);
    (realm, probe)
}

fn text(rt: &mut JsRuntime, script: &str) -> String {
    match rt.evaluate_script(script) {
        Ok(JsValue::String(s)) => s,
        other => panic!("{other:?}"),
    }
}

fn collect() {
    boa_gc::force_collect();
    boa_gc::force_collect();
}

#[test]
fn a_dropped_empty_realm_is_collected() {
    let mut rt = JsRuntime::new().expect("runtime");
    let (realm, probe) = realm_with_token(&mut rt, "1");
    assert!(rt.drop_realm(realm));
    collect();
    assert_eq!(
        probe.strong_count(),
        0,
        "the dropped realm is still reachable after a collection"
    );
}

#[test]
fn a_dropped_realm_whose_script_ran_is_collected() {
    let mut rt = JsRuntime::new().expect("runtime");
    // What a document's script commonly leaves: objects with a prototype
    // change, classes, closures, a pending promise job, an error stack.
    let (realm, probe) = realm_with_token(
        &mut rt,
        "var p = Object.create({ base: 1 }); Object.setPrototypeOf(p, Array.prototype);\
         class A { m() { return 1; } } class B extends A {} var b = new B();\
         var keep = function () { return b.m() + p.length; };\
         Promise.resolve().then(keep);\
         try { null.x; } catch (e) { var s = e.stack; }\
         globalThis.data = new Array(1000).fill({ k: 1 });",
    );
    assert!(rt.drop_realm(realm));
    collect();
    assert_eq!(
        probe.strong_count(),
        0,
        "the dropped realm is still reachable after a collection"
    );
}

#[test]
fn every_dropped_realm_is_collected() {
    let mut rt = JsRuntime::new().expect("runtime");
    let probes: Vec<Weak<()>> = (0..10)
        .map(|i| {
            let (realm, probe) = realm_with_token(&mut rt, &format!("globalThis.n = {i};"));
            assert!(rt.drop_realm(realm));
            probe
        })
        .collect();
    collect();
    let live = probes.iter().filter(|p| p.strong_count() > 0).count();
    assert_eq!(live, 0, "{live} of 10 dropped realms are still reachable");
}

/// The fix must not free what is still used: a realm that is not dropped
/// keeps working after a collection, and an object of a dropped realm that
/// the main realm still holds keeps its prototype.
#[test]
fn a_kept_realm_and_a_held_object_survive_a_collection() {
    let mut rt = JsRuntime::new().expect("runtime");
    let (kept, probe) = realm_with_token(&mut rt, "globalThis.n = 7;");
    let other = rt.create_realm().expect("realm");
    let outer = rt.enter_realm(other);
    rt.evaluate_script("globalThis.made = Object.create({ tag: 'proto-of-dropped' });")
        .expect("script");
    rt.enter_realm(outer);
    rt.expose_realm_global(RealmId::MAIN, "other", other)
        .expect("expose");
    rt.evaluate_script("globalThis.held = other.made; delete globalThis.other;")
        .expect("script");
    assert!(rt.drop_realm(other));
    collect();
    assert_eq!(
        probe.strong_count(),
        1,
        "the realm that was not dropped lost its native"
    );
    rt.enter_realm(kept);
    assert_eq!(text(&mut rt, "String(n)"), "7");
    rt.enter_realm(RealmId::MAIN);
    assert_eq!(
        text(&mut rt, "held.tag + ':' + Object.getPrototypeOf(held).tag"),
        "proto-of-dropped:proto-of-dropped"
    );
}

#[test]
fn a_dropped_realm_that_ran_a_host_turn_is_collected() {
    // IDLE-GROWTH: a host turn's body is compiled once per realm and kept;
    // the realm's compiled bodies must go with it.
    let mut rt = JsRuntime::new().expect("runtime");
    let (realm, probe) = realm_with_token(&mut rt, "1");
    let outer = rt.enter_realm(realm);
    rt.evaluate_host_turn("return typeof __realmToken;", &[])
        .expect("host turn");
    rt.enter_realm(outer);
    assert!(rt.drop_realm(realm));
    collect();
    assert_eq!(
        probe.strong_count(),
        0,
        "the dropped realm is still reachable after a collection"
    );
}
