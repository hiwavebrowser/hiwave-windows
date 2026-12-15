//! IC-ADD-TRANSITION retention (Atlas's rule from #1532/#1578): a cached add's ChainGuard holds the
//! shapes of the chain it walked WEAKLY, so a parent-realm add site that added a property to objects
//! made in child realms keeps none of those realms alive. Three child realms each hand the parent an
//! object Q whose prototype is the child's own `Object.prototype`; the parent's site adds to
//! objects made from Q (the guard covers Q and the child's `Object.prototype`). With the realms
//! unreferenced, a collection, more allocation and two collections: no child `Object.prototype`
//! may be alive. Both ways of holding a chain strongly fail it (a link's shape points at the next
//! object; the entry's new shape at the receiver's prototype). Boa's Context directly, so the test
//! can ClearKeptObjects. Runs in `cargo test -p rustkit-js`.

use boa_engine::{Context, JsValue, Source, js_string, property::PropertyKey};

#[test]
fn a_cached_add_keeps_no_realm_whose_chain_it_guarded() {
    let mut context = Context::default();
    let eval = |context: &mut Context, src: &str| {
        context.eval(Source::from_bytes(src.as_bytes())).unwrap()
    };
    eval(
        &mut context,
        "var add = function (o) { o.zzAdd = 1; }; var protos = [];",
    );
    for _ in 0..3 {
        let realm = context.create_realm().unwrap();
        let parent = context.enter_realm(realm);
        // Q is an ordinary prototype in the child whose own prototype is the child's
        // Object.prototype, so the guarded chain is [Q, child Object.prototype]: Q's shape points at
        // the child's Object.prototype, and holding that shape strongly would keep the realm.
        let object: JsValue = eval(
            &mut context,
            "var Q = Object.create(Object.prototype); Q.k = 1; Q",
        );
        drop(context.enter_realm(parent));
        let key = PropertyKey::from(js_string!("cur"));
        context
            .global_object()
            .set(key, object, false, &mut context)
            .unwrap();
        eval(
            &mut context,
            "var P = Object.getPrototypeOf(cur); for (var i = 0; i < 5; i++) add(Object.create(cur)); \
             protos.push(new WeakRef(P)); P = undefined; cur = undefined;",
        );
    }
    context.clear_kept_objects();
    boa_gc::force_collect();
    eval(
        &mut context,
        "for (var j = 0; j < 300; j++) Object.create({});",
    );
    context.clear_kept_objects();
    boa_gc::force_collect();
    boa_gc::force_collect();
    let live = eval(
        &mut context,
        "protos.filter(function (w) { return w.deref() !== undefined }).length",
    );
    assert_eq!(
        live.as_number(),
        Some(0.0),
        "child Object.prototypes (and their realms) still alive: {live:?}"
    );
}
