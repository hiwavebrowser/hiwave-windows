//! IC-POLY-REGRESS (#1532 follow-up): an inline-cache site must not keep alive what it has seen.
//! #1532's one-compare check held the site's first shape strongly, and a shape holds its
//! prototype, so a site kept the prototype of the first object it read (and everything that
//! prototype reaches) for as long as its code lived: a runner's code that read one object from an
//! iframe kept the iframe's whole realm. Speedometer 3.1 runs every workload in a fresh iframe;
//! batch 150's per-workload runs put four workloads 7-29% slower with #1532.
//!
//! How a prototype is freed at all: the root shape's prototype-transition table is keyed by the
//! prototype (strongly) with the child shape as a weak value, and is pruned of dead values once
//! every 255 prototype transitions. So a prototype goes when its child shapes have died AND a prune
//! has run. A site that holds a child shape strongly keeps the transition live through every
//! prune, and the prototype with it, for good.
//!
//! Boa's `Context` is used directly so the test can clear the `WeakRef` kept list itself
//! (`clear_kept_objects`, the spec's ClearKeptObjects). The control (no read site) shows the
//! prototype is freed in this harness. Runs in rustkit-js's integration tests.

use boa_engine::{Context, Source};

fn prototype_survives(read_through_a_site: bool) -> bool {
    let mut context = Context::default();
    let read = if read_through_a_site { "for (var i = 0; i < 3; i++) rd(o);" } else { "" };
    let script = format!(
        "var rd = function (o) {{ return o.x }}; var wr;\
         (function () {{ var proto = {{ pad: [1, 2, 3] }}; var o = Object.create(proto); o.x = 1;\
         {read} wr = new WeakRef(proto); }})();"
    );
    context.eval(Source::from_bytes(script.as_bytes())).unwrap();
    context.clear_kept_objects();
    // The object dies, and with it (unless something holds it) its shape.
    boa_gc::force_collect();
    // 300 more prototype transitions from the same root shape: at least one prune.
    context.eval(Source::from_bytes("for (var j = 0; j < 300; j++) Object.create({});")).unwrap();
    context.clear_kept_objects();
    boa_gc::force_collect();
    boa_gc::force_collect();
    let alive = context.eval(Source::from_bytes("wr.deref() !== undefined")).unwrap();
    alive.as_boolean().unwrap()
}

#[test]
fn a_read_site_does_not_keep_the_prototype_of_an_object_it_read() {
    assert!(!prototype_survives(false), "control: with no read site the prototype is collected");
    assert!(!prototype_survives(true), "the read site kept a dead object's prototype alive");
}
