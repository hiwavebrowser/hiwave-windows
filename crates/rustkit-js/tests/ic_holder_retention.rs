//! IC-HOLDER-WEAK: an inline-cache entry for a property found on the receiver's PROTOTYPE must not keep
//! that prototype's realm alive. The `ic-holder` patch caches such a slot with the prototype's shape
//! (`CacheEntry::holder`), and held it strongly: a parent-realm read site that read an accessor off a
//! child realm's prototype (Speedometer's runner reading `frame.contentDocument.body`, `body` being an
//! accessor on the child's `Document.prototype`) kept up to four old child realms alive across
//! navigations (Athena's trace, athena/mem-speedo frame_hold_probe_tests.rs; #1558 fixed the other two
//! roots). Here each of 3 child realms (3: past 4 shapes the site goes megamorphic and drops its
//! entries, holders and all) makes an object whose prototype has a `body` getter; one read site in
//! the parent realm reads it. The holder is the shape of that prototype, which holds ITS prototype:
//! the child realm's `Object.prototype`, so that is what is probed. After the realms are dropped, a
//! collection, a prune and a collection, none may still be alive. Boa's Context directly, so the test
//! can ClearKeptObjects.
//! Runs in rustkit-js's integration tests.

use boa_engine::{Context, JsValue, Source, js_string, property::PropertyKey};

#[test]
fn a_prototype_slot_read_site_keeps_no_realm_whose_prototype_it_read() {
    let mut context = Context::default();
    let eval = |context: &mut Context, src: &str| context.eval(Source::from_bytes(src.as_bytes())).unwrap();
    eval(&mut context, "var rd = function (o) { return o.body }; var protos = [];");
    for _ in 0..3 {
        let realm = context.create_realm().unwrap();
        let parent = context.enter_realm(realm);
        // The child's own "document": its prototype carries `body` as an accessor, as
        // Document.prototype does; the read is a prototype slot (an `ic-holder` entry).
        let object: JsValue = eval(
            &mut context,
            "function Doc() {} Object.defineProperty(Doc.prototype, 'body', { get: function () { return 1 }, configurable: true });\
             new Doc()",
        );
        drop(context.enter_realm(parent));
        let key = PropertyKey::from(js_string!("cur"));
        context.global_object().set(key, object, false, &mut context).unwrap();
        eval(&mut context, "for (var i = 0; i < 3; i++) rd(cur); protos.push(new WeakRef(Object.getPrototypeOf(Object.getPrototypeOf(cur)))); cur = undefined;");
    }
    context.clear_kept_objects();
    boa_gc::force_collect();
    eval(&mut context, "for (var j = 0; j < 300; j++) Object.create({});");
    context.clear_kept_objects();
    boa_gc::force_collect();
    boa_gc::force_collect();
    let live = eval(&mut context, "protos.filter(function (w) { return w.deref() !== undefined }).length");
    assert_eq!(live.as_number(), Some(0.0), "child prototypes (and their realms) still alive: {live:?}");
}
