//! IC-MONO-V2, HIWAVE PATCH (gc-epoch) in the vendored boa_gc: the contract the inline cache's
//! one-compare check relies on. Nothing is freed outside a collection, and every collection advances
//! the process-wide epoch first; so a reader that sees the same epoch twice knows nothing it saw
//! alive in between has been freed. One test in this file: the epoch is process-wide, and another
//! test's collection on a parallel thread would move it. Runs in rustkit-js's integration tests.

#[test]
fn nothing_is_freed_without_a_collection_and_a_collection_advances_the_epoch() {
    let before = boa_gc::gc_epoch();
    let value = boa_gc::Gc::new(5u32);
    let weak = boa_gc::WeakGc::new(&value);
    drop(value);
    assert_eq!(boa_gc::gc_epoch(), before, "dropping the last handle is not a collection");
    assert!(weak.is_upgradable(), "nothing is freed without a collection");
    boa_gc::force_collect();
    assert!(boa_gc::gc_epoch() > before, "a collection advances the epoch");
    assert!(!weak.is_upgradable(), "the collection freed it");
}
