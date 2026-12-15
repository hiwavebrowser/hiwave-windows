//! IC-PROTO-CHAIN retention (Atlas's rule from #1532/#1578: a retention test for any new reference
//! a cache holds): a deep read's `DeepEntry` holds the chain it guarded only through its
//! ChainGuard's WEAK links, so a parent-realm read site that read a method two and three prototype
//! levels up on objects made in child realms keeps none of those realms alive. Three child realms
//! each hand the parent an object L whose chain is L -> M -> H, H holding the method; the parent's
//! site reads it on L (two levels up) and on objects made from L (three). With the realms
//! unreferenced, a collection, more allocation and two collections: no H (and no child realm) may
//! be alive. Boa's Context directly, so the test can ClearKeptObjects. Runs in
//! `cargo test -p rustkit-js`.

use boa_engine::{Context, JsValue, Source, js_string, property::PropertyKey};

#[test]
fn a_cached_deep_read_keeps_no_realm_whose_chain_it_guarded() {
    let mut context = Context::default();
    let eval = |context: &mut Context, src: &str| {
        context.eval(Source::from_bytes(src.as_bytes())).unwrap()
    };
    eval(
        &mut context,
        "var read = function (o) { return o.zzDeep; }; var holders = []; var sum = 0;",
    );
    for _ in 0..3 {
        let realm = context.create_realm().unwrap();
        let parent = context.enter_realm(realm);
        let object: JsValue = eval(
            &mut context,
            "var H = { zzDeep: 1 }; var M = Object.create(H); var L = Object.create(M); L",
        );
        drop(context.enter_realm(parent));
        let key = PropertyKey::from(js_string!("cur"));
        context
            .global_object()
            .set(key, object, false, &mut context)
            .unwrap();
        eval(
            &mut context,
            "for (var i = 0; i < 5; i++) { sum += read(cur); sum += read(Object.create(cur)); } \
             holders.push(new WeakRef(Object.getPrototypeOf(Object.getPrototypeOf(cur)))); cur = undefined;",
        );
    }
    let sum = eval(&mut context, "sum");
    assert_eq!(sum.as_number(), Some(30.0), "every deep read answered: {sum:?}");
    context.clear_kept_objects();
    boa_gc::force_collect();
    eval(&mut context, "for (var j = 0; j < 300; j++) Object.create({});");
    context.clear_kept_objects();
    boa_gc::force_collect();
    boa_gc::force_collect();
    let live = eval(
        &mut context,
        "holders.filter(function (w) { return w.deref() !== undefined }).length",
    );
    assert_eq!(
        live.as_number(),
        Some(0.0),
        "child holders (and their realms) still alive: {live:?}"
    );
}
