//! INLINE-CACHE (JS speed track S0-1), HIWAVE PATCH (ic-proto-chain): a property read found more
//! than one prototype level up (a method on a class two levels up the hierarchy) is cached with a
//! `ChainGuard` over the receiver's prototype chain, instead of walking [[Get]] on every read
//! (jit_plan.md: ~49x V8 Ignition on 2026-11-15, 41x on develop a6500714). The count that shows it
//! is the vm-stats `GetPropertyByName` miss counter (`ic_proto_chain_hits.rs`, alone in its file: the
//! counter is per process); the tests here pin what the guard must still see. Runs in
//! `cargo test -p rustkit-js` (CI and the batch).

use rustkit_js::{JsRuntime, JsValue};

fn s(rt: &mut JsRuntime, src: &str) -> String {
    match rt.evaluate_script(src).unwrap() {
        JsValue::String(s) => s,
        other => panic!("{src}: {other:?}"),
    }
}

/// What a held guard must still see after the site is warm: a shadowing property added below the
/// holder, the holder's own method replaced, the chain re-linked, a deleted method, and a getter
/// two levels up called with the receiver as `this`.
#[test]
fn a_cached_deep_read_sees_every_change_on_the_chain() {
    let mut rt = JsRuntime::new().unwrap();
    let got = s(
        &mut rt,
        "class A { m() { return 'a' } get g() { return this.tag } } class B extends A {} class C extends B {}\
         var read = function (o) { return o.m() };\
         var o = new C(); o.tag = 'me'; var out = [];\
         for (var i = 0; i < 5; i++) read(o);\
         out.push(read(o));\
         B.prototype.m = function () { return 'b' }; out.push(read(o));\
         delete B.prototype.m; out.push(read(o));\
         A.prototype.m = function () { return 'a2' }; out.push(read(o));\
         Object.setPrototypeOf(C.prototype, { m: function () { return 'z' } }); out.push(read(o));\
         var getg = function (x) { return x.g }; var p = new (class extends (class extends A {}) {})(); p.tag = 't';\
         for (var j = 0; j < 5; j++) getg(p);\
         out.push(getg(p));\
         out.join(',')",
    );
    assert_eq!(got, "a,b,a,a2,z,t");
}

/// A Proxy or a dictionary-mode object on the chain: the read still answers what [[Get]] answers.
#[test]
fn a_deep_read_through_a_proxy_or_a_dictionary_object_stays_right() {
    let mut rt = JsRuntime::new().unwrap();
    let got = s(
        &mut rt,
        "var calls = 0; var base = { m: 1 };\
         var mid = new Proxy(Object.create(base), { get: function (t, k, r) { calls++; return Reflect.get(t, k, r) } });\
         var low = Object.create(mid); var read = function (o) { return o.m };\
         for (var i = 0; i < 5; i++) read(low);\
         var dict = Object.create(base); for (var k = 0; k < 200; k++) dict['k' + k] = k; for (var k = 0; k < 200; k++) delete dict['k' + k];\
         var under = Object.create(Object.create(dict));\
         for (var i = 0; i < 5; i++) read(under);\
         base.m = 2; var a = read(under); dict.m = 3; var b = read(under);\
         [calls, a, b].join(',')",
    );
    assert_eq!(got, "5,2,3");
}

/// A getter two or more levels up that changes the receiver while it runs (the independent R1 on
/// #1615): a memoising getter defines an own property on `this`, so the second read must answer
/// that property without running the getter again; a getter that re-links `this`'s chain must be
/// read through the new chain next time. The deep entry is captured after the getter has run, so
/// the capture must check what it records against the lookup.
#[test]
fn a_getter_that_changes_the_receiver_is_not_cached_past_its_change() {
    let mut rt = JsRuntime::new().unwrap();
    let got = s(
        &mut rt,
        "var runs = 0;\
         class Base { get cfg() { runs++; var v = { n: runs }; Object.defineProperty(this, 'cfg', { value: v }); return v } }\
         class Mid extends Base {} class Leaf extends Mid {}\
         var read = function (o) { return o.cfg };\
         var o = new Leaf(); var a = read(o); var b; var err = 'none';\
         try { b = read(o) } catch (e) { err = e.constructor.name }\
         var X = { val: 'x' };\
         class P { get val() { Object.setPrototypeOf(this, X); return 'p' } } class Q extends P {} class R extends Q {}\
         var rv = function (o) { return o.val }; var r = new R(); var r1 = rv(r); var r2 = rv(r);\
         [runs, a === b, err, r1, r2].join(',')",
    );
    assert_eq!(got, "1,true,none,p,x");
}

/// The delta R1 on #1615's two cases: a getter three levels up that defines the name on an object
/// BELOW the holder but above the receiver (Mid.prototype), and a holder whose getter replaces its
/// own property with a data property whose value is a function (a stale getter slot
/// would call it). Each read must answer what [[Get]] answers after the change.
#[test]
fn a_getter_that_changes_the_chain_below_or_at_the_holder_is_seen() {
    let mut rt = JsRuntime::new().unwrap();
    let got = s(
        &mut rt,
        "var runs = 0;\
         class Top { get k() { runs++; Object.defineProperty(Mid.prototype, 'k', { value: 'mid', configurable: true }); return 'top' } }\
         class Mid extends Top {} class Low extends Mid {} class Leaf extends Low {}\
         var read = function (o) { return o.k };\
         var o = new Leaf(); var a = read(o); var b = read(o); var c = read(new Leaf());\
         var self = 0;\
         class H { get h() { self++; Object.defineProperty(H.prototype, 'h', { value: function () { return 'called' }, configurable: true }); return 'getter' } }\
         class H2 extends H {} class H3 extends H2 {}\
         var rh = function (o) { return o.h };\
         var p = new H3(); var d = rh(p); var e = typeof rh(p); var f = typeof rh(new H3());\
         [runs, a, b, c, self, d, e, f].join(',')",
    );
    assert_eq!(got, "1,top,mid,mid,1,getter,function,function");
}
