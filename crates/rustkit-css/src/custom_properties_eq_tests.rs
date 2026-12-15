//! CUSTOM-PROPS-EQ (REBUILD-UNCHANGED-FRAME step 1): `CustomProperties`' equality.
//!
//! The box-tree diff of the incremental layout path compares every box's style, and through it this equality.
//! It merged both whole inherited chains into new maps (`to_map`) unless the two were the same object, which
//! two builds never are. On yahoo (Tailwind, dozens of `--tw-*` per element) an unchanged relayout spent ~350 ms
//! there with `RUSTKIT_INCREMENTAL_LAYOUT=on`, against ~9 ms for the full layout
//! (`docs/design/REBUILD_UNCHANGED_FRAME.md`).
//!
//! Equal chains of the same shape must compare equal without a merge; the answer must stay the merged view's
//! for every other shape (a different layering of the same values, masks).
//! Run by: `cargo test -p rustkit-css --lib custom_properties_eq_tests` (the rustkit-css suite, batch stage 1).

use super::*;
use std::collections::HashMap;
use std::sync::Arc;

fn layer(pairs: &[(&str, Option<&str>)]) -> HashMap<String, Option<String>> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.map(str::to_string))).collect()
}

fn root(n: usize) -> Arc<CustomProperties> {
    Arc::new(CustomProperties::from_map((0..n).map(|i| (format!("--tw-{i}"), format!("{i}px"))).collect()))
}

/// What one build makes for an element three levels down a Tailwind page: a big `:root` layer and small ones.
fn build_chain() -> CustomProperties {
    let mut cur = root(300);
    cur = Arc::new(CustomProperties::over(&cur, layer(&[("--tw-1", Some("a")), ("--x", Some("1"))])));
    cur = Arc::new(CustomProperties::over(&cur, layer(&[("--tw-2", None)])));
    CustomProperties::over(&cur, layer(&[("--y", Some("2"))]))
}

fn merges() -> u64 {
    TO_MAP_MERGES.with(|n| n.get())
}

#[test]
fn equal_chains_from_two_builds_compare_equal_without_a_merge() {
    let (a, b) = (build_chain(), build_chain());
    let before = merges();
    assert!(a == b);
    assert_eq!(merges() - before, 0, "the equality merged whole chains into maps");
}

#[test]
fn a_different_layering_of_the_same_values_is_equal() {
    let a = build_chain();
    let flat = CustomProperties::from_map(a.to_map());
    assert!(a == flat);
    assert!(flat == a);
}

#[test]
fn a_mask_is_a_difference() {
    let base = root(4);
    let masked = CustomProperties::over(&base, layer(&[("--tw-1", None)]));
    let plain = CustomProperties::over(&root(4), layer(&[]));
    assert!(masked != plain);
    let masked_too = CustomProperties::over(&root(4), layer(&[("--tw-1", None)]));
    assert!(masked == masked_too);
}

#[test]
fn the_same_own_layer_over_different_parents_is_not_equal() {
    let a = CustomProperties::over(&root(4), layer(&[("--x", Some("1"))]));
    let other_root = Arc::new(CustomProperties::from_map([("--tw-0".to_string(), "9px".to_string())].into()));
    let b = CustomProperties::over(&other_root, layer(&[("--x", Some("1"))]));
    assert!(a != b);
}

#[test]
fn a_different_value_deep_in_the_chain_is_not_equal() {
    let a = build_chain();
    let mut cur = root(300);
    cur = Arc::new(CustomProperties::over(&cur, layer(&[("--tw-1", Some("b")), ("--x", Some("1"))])));
    cur = Arc::new(CustomProperties::over(&cur, layer(&[("--tw-2", None)])));
    let b = CustomProperties::over(&cur, layer(&[("--y", Some("2"))]));
    assert!(a != b);
}

#[test]
fn an_override_that_restates_the_inherited_value_is_equal() {
    // own layers differ ({--tw-1: 1px} vs {}), merged views agree: the fallback answers.
    let a = CustomProperties::over(&root(4), layer(&[("--tw-1", Some("1px"))]));
    let b = CustomProperties::over(&root(4), layer(&[]));
    assert!(a == b);
}

/// #1704 R1 (Prometheus, Atlas 2026-12-06): equal own layers over parents that differ only in what those layers
/// override are equal. The walk must not answer from the parents alone.
#[test]
fn an_override_that_hides_the_parents_difference_is_equal() {
    let pa = Arc::new(CustomProperties::from_map([("--x".to_string(), "a".to_string())].into()));
    let pb = Arc::new(CustomProperties::from_map([("--x".to_string(), "b".to_string())].into()));
    let a = CustomProperties::over(&pa, layer(&[("--x", Some("1"))]));
    let b = CustomProperties::over(&pb, layer(&[("--x", Some("1"))]));
    assert_eq!(a.to_map(), b.to_map());
    assert!(a == b);
}

/// The same with a `None` entry: a mask hides the parents' difference.
#[test]
fn a_mask_that_hides_the_parents_difference_is_equal() {
    let pa = Arc::new(CustomProperties::from_map([("--x".to_string(), "a".to_string())].into()));
    let pb = Arc::new(CustomProperties::from_map([("--x".to_string(), "b".to_string())].into()));
    let a = CustomProperties::over(&pa, layer(&[("--x", None)]));
    let b = CustomProperties::over(&pb, layer(&[("--x", None)]));
    assert_eq!(a.to_map(), b.to_map());
    assert!(a == b);
}

/// #1704 R1 nit: one chain ends while the other goes on below a layer that shadows everything under it. The
/// walk reaches the `_ => break` branch and the merged views decide (equal here).
#[test]
fn an_extra_layer_below_a_shadowing_layer_is_equal() {
    let below = Arc::new(CustomProperties::from_map([("--x".to_string(), "a".to_string())].into()));
    let a = CustomProperties::over(&below, layer(&[("--x", Some("1"))]));
    let b = CustomProperties::from_map([("--x".to_string(), "1".to_string())].into());
    assert!(a.parent.is_some() && b.parent.is_none(), "the shapes differ in length");
    assert!(a == b);
    assert!(b == a);
    let c = CustomProperties::from_map([("--x".to_string(), "2".to_string())].into());
    assert!(a != c);
}
