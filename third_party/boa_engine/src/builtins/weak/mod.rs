//! Boa's implementation of ECMAScript's `WeakRef` object, plus the weak-key table that `WeakMap` and
//! `WeakSet` share.

mod weak_ref;

pub(crate) use weak_ref::WeakRef;

use crate::{JsData, JsValue, object::ErasedVTableObject, object::JsObject, symbol::JsSymbol};
use boa_gc::{Finalize, Trace};
use std::collections::HashMap;

// HIWAVE PATCH (weak-symbol-keys): a symbol is a valid weak key, as in Chrome 148. See patches/weak-symbol-keys.md.

/// A value that [`CanBeHeldWeakly`](https://tc39.es/ecma262/#sec-canbeheldweakly): an object, or a symbol that is
/// not in the global symbol registry.
#[derive(Debug, Clone)]
pub(crate) enum WeakKey {
    Object(JsObject),
    Symbol(JsSymbol),
}

impl WeakKey {
    /// `CanBeHeldWeakly ( v )`: `None` when `v` cannot be held weakly.
    pub(crate) fn from_value(value: &JsValue) -> Option<Self> {
        if let Some(object) = value.as_object() {
            return Some(Self::Object(object));
        }
        let symbol = value.as_symbol()?;
        (!super::symbol::is_registered(&symbol)).then_some(Self::Symbol(symbol))
    }
}

/// The storage of a `WeakMap` (`V` = value) or `WeakSet` (`V` = `()`).
///
/// Object keys are held weakly by the garbage collector. `boa_gc` cannot hold a symbol weakly, so a symbol key is
/// held strongly until it is deleted or the table is dropped. That is not observable from script (a collector may
/// keep a key alive for any length of time) and costs memory only for programs that key tables by symbol.
#[derive(Trace, Finalize, JsData)]
pub(crate) struct WeakTable<V: Trace + 'static> {
    objects: boa_gc::WeakMap<ErasedVTableObject, V>,
    symbols: HashMap<JsSymbol, V>,
}

impl<V: Trace + Clone + 'static> WeakTable<V> {
    pub(crate) fn new() -> Self {
        Self {
            objects: boa_gc::WeakMap::new(),
            symbols: HashMap::new(),
        }
    }

    pub(crate) fn insert(&mut self, key: &WeakKey, value: V) {
        match key {
            WeakKey::Object(object) => self.objects.insert(object.inner(), value),
            WeakKey::Symbol(symbol) => {
                self.symbols.insert(symbol.clone(), value);
            }
        }
    }

    pub(crate) fn remove(&mut self, key: &WeakKey) -> bool {
        match key {
            WeakKey::Object(object) => self.objects.remove(object.inner()),
            WeakKey::Symbol(symbol) => self.symbols.remove(symbol).is_some(),
        }
    }

    pub(crate) fn contains_key(&self, key: &WeakKey) -> bool {
        match key {
            WeakKey::Object(object) => self.objects.contains_key(object.inner()),
            WeakKey::Symbol(symbol) => self.symbols.contains_key(symbol),
        }
    }

    pub(crate) fn get(&self, key: &WeakKey) -> Option<V> {
        match key {
            WeakKey::Object(object) => self.objects.get(object.inner())?.value().map(|v| (*v).clone()),
            WeakKey::Symbol(symbol) => self.symbols.get(symbol).cloned(),
        }
    }
}
