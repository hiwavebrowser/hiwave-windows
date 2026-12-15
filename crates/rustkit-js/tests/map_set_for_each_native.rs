//! BOA-MAP-DELETE: a `Map`/`Set` delete now leaves an empty entry in place until compaction (O(1)
//! deletes), so Boa's `for_each_native` (Rust's own walk over a map or set: `JsMap::for_each_native`,
//! `JsSet::for_each_native`, and the `TryFromJs` conversions of a JS Map into a Rust map) must step past
//! one. Upstream's loop `continue`d without advancing its index and spun forever on an empty entry.
//! Runs in rustkit-js's integration tests (CI and the batch).

use boa_engine::{
    Context,
    object::builtins::{JsMap, JsSet},
};

#[test]
fn map_for_each_native_steps_past_a_deleted_entry() {
    let context = &mut Context::default();
    let map = JsMap::new(context);
    for i in 0..3 {
        map.set(i, i * 10, context).unwrap();
    }
    map.delete(1, context).unwrap();
    let mut seen = Vec::new();
    map.for_each_native(|k, v| {
        seen.push((k.as_number().unwrap(), v.as_number().unwrap()));
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, [(0.0, 0.0), (2.0, 20.0)]);
}

#[test]
fn set_for_each_native_steps_past_a_deleted_entry() {
    let context = &mut Context::default();
    let set = JsSet::new(context);
    for i in 0..3 {
        set.add(i, context).unwrap();
    }
    assert!(set.delete(1));
    let mut seen = Vec::new();
    set.for_each_native(|v| {
        seen.push(v.as_number().unwrap());
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, [0.0, 2.0]);
}
