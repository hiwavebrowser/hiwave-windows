//! HIWAVE PATCH (gc-drop-no-tls): the other half of `gc_drop_tls.rs`. While a thread sweeps,
//! a handle drop still reads the thread-local flag and skips the boxes the sweep frees. Runs in
//! rustkit-js's integration tests (gate stage 1).
//! `boa_gc::drop_tls_checks()` exists only with debug assertions (the dev/test profile `cargo test`
//! and the gate use), so a `--release` example such as jsbench pays nothing for it.
//! Compiled only with debug assertions, where the counter exists: `cargo test --release` or
//! `--profile parity` skips this file instead of failing to build it.
#![cfg(debug_assertions)]

use boa_gc::{Finalize, Gc, GcRefCell, Trace, WeakGc};

#[derive(Trace, Finalize)]
struct Node {
    next: GcRefCell<Option<Gc<Node>>>,
}

/// During a sweep the flag is still read, and a handle freed in the sweep is not touched: a cycle
/// of two nodes, unreachable, is collected without either drop reaching the other's freed box.
#[test]
fn a_sweep_still_skips_the_handles_it_frees() {
    let a = Gc::new(Node { next: GcRefCell::new(None) });
    let b = Gc::new(Node { next: GcRefCell::new(Some(a.clone())) });
    *a.next.borrow_mut() = Some(b.clone());
    let (wa, wb) = (WeakGc::new(&a), WeakGc::new(&b));
    drop(a);
    drop(b);
    let before = boa_gc::drop_tls_checks();
    boa_gc::force_collect();
    assert!(!wa.is_upgradable() && !wb.is_upgradable(), "the cycle was collected");
    assert!(boa_gc::drop_tls_checks() > before, "the sweep's drops asked whether a sweep runs");
}
