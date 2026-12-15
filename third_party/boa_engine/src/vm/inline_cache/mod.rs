use arrayvec::ArrayVec;
use itertools::Itertools;
use std::{cell::Cell, fmt};

use boa_gc::{Finalize, GcRefCell, Trace};

use crate::{
    JsString,
    object::JsPrototype,
    object::shape::{
        Shape, WeakShape,
        slot::{Slot, SlotAttributes},
    },
    property::PropertyKey,
};

#[cfg(test)]
mod tests;

// HIWAVE PATCH (chain-guard): a guard over a prototype chain (IC-ADD-TRANSITION, IC-PROTO-CHAIN).
mod chain_guard;
pub(crate) use chain_guard::ChainGuard;

pub(crate) const PIC_CAPACITY: usize = 4;

/// A cached shape-to-slot mapping for a polymorphic inline cache.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct CacheEntry {
    /// A weak reference is kept to the shape to avoid the shape preventing deallocation.
    pub(crate) shape: WeakShape,
    // HIWAVE PATCH (ic-holder): for a slot found on the receiver's prototype, the prototype's
    // shape when the entry was made. The entry is keyed on the receiver's shape alone, which does
    // not change when the prototype's properties do; a hit also requires the prototype's shape now
    // to be this one, so a deleted or redefined prototype property (which gives the prototype a
    // new shape) misses instead of indexing a slot that has moved or gone. A stale entry is
    // dropped on its next lookup.
    // HIWAVE PATCH (ic-holder-weak): held WEAKLY (`Holder`), not strongly: a strong prototype
    // shape holds its own prototype, so a parent-realm site that read an accessor off a child
    // realm's prototype (`frame.contentDocument.body`) kept up to four old child realms alive
    // across navigations (IC-HOLDER-WEAK).
    pub(crate) holder: Option<Holder>,
    #[unsafe_ignore_trace]
    pub(crate) slot: Slot,
}

/// HIWAVE PATCH (ic-holder-weak): a prototype slot's holder shape, by address, with a weak reference
/// and the GC epoch at which it was last known alive. While the epoch is unchanged no collection
/// has run, so the shape is still alive and owns `addr`: the freshness check is an address compare.
/// After a collection the weak is checked once (`valid`); a dead holder makes the entry stale.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct Holder {
    #[unsafe_ignore_trace]
    addr: usize,
    weak: WeakShape,
    #[unsafe_ignore_trace]
    epoch: u64,
}

impl Holder {
    fn new(shape: &Shape) -> Self {
        Self { addr: shape.to_addr_usize(), weak: shape.into(), epoch: boa_gc::gc_epoch() }
    }

    /// Whether the holder shape is still alive (so `addr` is still its address).
    #[inline]
    fn valid(&mut self) -> bool {
        let epoch = boa_gc::gc_epoch();
        if self.epoch == epoch {
            return true;
        }
        if !self.weak.is_alive() {
            return false;
        }
        self.epoch = epoch;
        true
    }
}

/// An inline cache entry for a property access.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct InlineCache {
    /// The property that is accessed.
    pub(crate) name: JsString,

    /// Multiple cached shape-to-slot entries.
    pub(crate) entries: GcRefCell<ArrayVec<CacheEntry, PIC_CAPACITY>>,

    /// Whether this access site has seen too many shapes and should no longer be cached.
    #[unsafe_ignore_trace]
    pub(crate) megamorphic: Cell<bool>,

    /// HIWAVE PATCH (ic-mono, ic-weak-mono): the site's first cached shape, as its address in
    /// `mono_addr` (0: none) and a WEAK reference (`mono_weak`, a clone of its entry's own weak, so
    /// one ephemeron for both). A hit is that address compare plus a check that the weak is still
    /// alive (`mono_hit`): no list walk, no upgrade, no clone. Alive means the address still belongs
    /// to that shape (boa_gc clears a dead key's weak before freeing it, in the same collection).
    /// Held weakly so a site keeps nothing alive: #1532 held it strongly, which kept the shape's
    /// prototype through every prune of the shape tree (a runner's site kept a dead iframe's realm;
    /// IC-POLY-REGRESS). `mono_holder_addr` is the prototype's shape for a prototype slot (0: own),
    /// kept alive by the mirrored entry's own `holder` while the entry exists; every path that drops
    /// that entry while its shape lives clears the mono. `entries` stays the source of truth.
    pub(crate) mono_weak: GcRefCell<Option<WeakShape>>,
    #[unsafe_ignore_trace]
    mono_addr: Cell<usize>,
    #[unsafe_ignore_trace]
    mono_holder_addr: Cell<usize>,
    /// HIWAVE PATCH (ic-holder-weak): the mono holder, weakly; re-checked with the mono shape when
    /// the GC epoch has moved (it is no longer kept alive by a strong entry holder).
    pub(crate) mono_holder_weak: GcRefCell<Option<WeakShape>>,
    #[unsafe_ignore_trace]
    mono_slot: Cell<Option<Slot>>,
    /// HIWAVE PATCH (ic-mono-epoch): the GC epoch (vendored boa_gc's `gc_epoch`) at which the mono
    /// shape was last known alive. While the epoch is unchanged no collection has run, so nothing
    /// has been freed and the shape still owns `mono_addr`: a hit needs no look at the weak.
    #[unsafe_ignore_trace]
    mono_epoch: Cell<u64>,

    /// HIWAVE PATCH (ic-exotic-get): whether `name` is a canonical numeric string (an array index,
    /// `Infinity`, `NaN`, `-0`, `1.5`, ...), the names for which a typed array's [[Get]] reads its
    /// elements and never the prototype, and the only names a mapped arguments object's [[Get]]
    /// can answer from its parameter map. Worked out once here so a hit does not parse the name.
    #[unsafe_ignore_trace]
    pub(crate) numeric_name: bool,
    /// HIWAVE PATCH (ic-add-transition): a cached property ADD at this site (see `AddEntry`).
    pub(crate) add: GcRefCell<Option<AddEntry>>,
    /// HIWAVE PATCH (ic-add-transition): adds recorded at this site; past `ADD_RECORD_MAX` the
    /// site is polymorphic for adds and records no more (each record walks the chain and
    /// allocates a guard, which a site seeing a new shape on every miss would pay every time).
    add_records: Cell<u8>,
    /// HIWAVE PATCH (ic-proto-chain): a read cached two or more prototype levels up (see
    /// `DeepEntry`), at a `GetPropertyByName` site.
    pub(crate) deep: GcRefCell<Option<DeepEntry>>,
    /// HIWAVE PATCH (ic-proto-chain): deep reads recorded at this site; past `DEEP_RECORD_MAX` it
    /// records no more (a record walks the chain and allocates a guard).
    deep_records: Cell<u8>,
}

/// HIWAVE PATCH (ic-add-transition): see `InlineCache::add_records`.
const ADD_RECORD_MAX: u8 = 4;

/// HIWAVE PATCH (ic-proto-chain): see `InlineCache::deep_records`.
const DEEP_RECORD_MAX: u8 = 4;

/// HIWAVE PATCH (ic-proto-chain): a property read whose slot is `steps` (2 to
/// `CHAIN_GUARD_MAX - 1`) prototype links above the receiver (a method two classes up). Valid
/// while `guard` (`ChainGuard::capture_n`) holds from the receiver to the holder; the holder it
/// returns is read at `slot`. Upstream marked such reads not cacheable, so each walked [[Get]]
/// (jit_plan.md: ~49x V8 Ignition per read). Held only through the guard's weak links: a site keeps
/// no realm alive (#1532).
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct DeepEntry {
    guard: ChainGuard,
    #[unsafe_ignore_trace]
    slot: Slot,
}

impl InlineCache {
    /// HIWAVE PATCH (ic-proto-chain): the cached deep read's holder and slot, if this site has one
    /// and its guard holds for `receiver`.
    /// A guard with a collected link can never hold again: the entry is dropped and the site may
    /// record afresh (an R1 nit on #1615: otherwise every later read re-scanned the dead links).
    pub(crate) fn deep_hit(&self, receiver: &crate::JsObject) -> Option<(crate::JsObject, Slot)> {
        let found = {
            let deep = self.deep.borrow();
            let deep = deep.as_ref()?;
            deep.guard.holder_n(receiver).map(|holder| (holder, deep.slot))
        };
        match found {
            Ok(hit) => Some(hit),
            Err(chain_guard::GuardMiss::Dead) => {
                *self.deep.borrow_mut() = None;
                self.deep_records.set(0);
                None
            }
            Err(chain_guard::GuardMiss::Changed) => None,
        }
    }

    /// HIWAVE PATCH (ic-proto-chain): cache a read found `steps` prototype links above `receiver`,
    /// unless the site has recorded `DEEP_RECORD_MAX` already or the chain cannot be guarded.
    pub(crate) fn record_deep(&self, receiver: &crate::JsObject, steps: u8, slot: Slot) {
        if self.deep_records.get() >= DEEP_RECORD_MAX {
            return;
        }
        self.deep_records.set(self.deep_records.get() + 1);
        let key = PropertyKey::from(self.name.clone());
        let Some(guard) = ChainGuard::capture_n(receiver, steps, &key, slot) else {
            return;
        };
        *self.deep.borrow_mut() = Some(DeepEntry { guard, slot });
    }
}

/// HIWAVE PATCH (ic-add-transition): a property add cached at a `SetPropertyByName` site: an object
/// with shape `old` that gains this site's name by an ordinary [[Set]] ends with shape `new`, the
/// value in storage slot `index`. Valid while `guard` holds over the chain from the object's
/// prototype (nothing up the chain has gained the name: no setter, no read-only property, no
/// Proxy). Both shapes are held weakly; `old`'s address compare is trusted while the GC epoch is
/// the one at which it was last seen alive, as `ChainGuard` does. Upstream marked every add
/// NOT_CACHEABLE, so each walked the whole [[Set]] path (IC-ADD-TRANSITION).
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct AddEntry {
    #[unsafe_ignore_trace]
    old_addr: usize,
    old: WeakShape,
    new: WeakShape,
    #[unsafe_ignore_trace]
    index: usize,
    guard: ChainGuard,
    #[unsafe_ignore_trace]
    epoch: Cell<u64>,
}

impl fmt::Display for InlineCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(name:{} entries:", self.name.display_escaped())?;

        if self.megamorphic.get() {
            return write!(f, "(megamorphic))");
        }

        let entries = self.entries.borrow();
        let entries = entries.iter().map(|e| e.shape.to_addr_usize()).format(", ");

        write!(f, "({entries:#x}))")
    }
}

impl InlineCache {
    /// HIWAVE PATCH (ic-add-transition): whether this site has a cached add, and whether it may
    /// still record one. A site with neither skips the add path on every miss.
    pub(crate) fn add_state(&self) -> (bool, bool) {
        (self.add.borrow().is_some(), self.add_records.get() < ADD_RECORD_MAX)
    }

    /// HIWAVE PATCH (ic-add-transition): if an object with `shape` (extensible, with `len` values in
    /// storage, prototype `prototype`) gaining this site's name is the cached add, the shape it
    /// ends with and the slot its value goes in.
    pub(crate) fn add_target(&self, shape: &Shape, len: usize, prototype: JsPrototype) -> Option<Shape> {
        let entry = self.add.borrow();
        let entry = entry.as_ref()?;
        if shape.to_addr_usize() != entry.old_addr || len != entry.index {
            return None;
        }
        let epoch = boa_gc::gc_epoch();
        if entry.epoch.get() != epoch {
            if !entry.old.is_alive() {
                return None;
            }
            entry.epoch.set(epoch);
        }
        let new = entry.new.upgrade()?;
        entry.guard.holds(prototype).then_some(new)
    }

    /// HIWAVE PATCH (ic-add-transition): record the add an ordinary [[Set]] just made: an object of
    /// shape `old` gained this site's name and now has shape `new`, the value in slot `index`.
    /// Only a plain add is recorded: both shapes shared (a unique shape changes in place, so old
    /// and new would be one address), the same prototype, the new property a writable,
    /// enumerable, configurable data property in the slot after the old ones, and a chain from
    /// the prototype that a `ChainGuard` can cover with the name absent all the way.
    pub(crate) fn record_add(&self, old: &Shape, new: &Shape, index: usize) {
        if self.add_records.get() >= ADD_RECORD_MAX {
            return;
        }
        if self.numeric_name || old.is_unique() || new.is_unique() || old.to_addr_usize() == new.to_addr_usize() {
            return;
        }
        let prototype = old.prototype();
        let same_prototype = match (&prototype, &new.prototype()) {
            (None, None) => true,
            (Some(a), Some(b)) => crate::JsObject::equals(a, b),
            _ => false,
        };
        if !same_prototype {
            return;
        }
        let key: PropertyKey = self.name.clone().into();
        let Some(slot) = new.lookup(&key) else {
            return;
        };
        let plain = SlotAttributes::WRITABLE | SlotAttributes::ENUMERABLE | SlotAttributes::CONFIGURABLE;
        if slot.index as usize != index
            || slot.attributes.is_accessor_descriptor()
            || !slot.attributes.contains(plain)
        {
            return;
        }
        self.add_records.set(self.add_records.get() + 1);
        let Some(guard) = ChainGuard::capture(prototype, Some(&key)) else {
            return;
        };
        *self.add.borrow_mut() = Some(AddEntry {
            old_addr: old.to_addr_usize(),
            old: old.into(),
            new: new.into(),
            index,
            guard,
            epoch: Cell::new(boa_gc::gc_epoch()),
        });
    }

    pub(crate) fn new(name: JsString) -> Self {
        // A canonical numeric string is ToString of a Number: it starts with a digit, `-`, `I`
        // (`Infinity`) or `N` (`NaN`). Every other name, nearly all of them, skips the parse.
        let numeric_name = name
            .code_unit_at(0)
            .is_some_and(|c| matches!(c, 0x30..=0x39 | 0x2D | 0x49 | 0x4E))
            && crate::builtins::typed_array::object::canonical_numeric_index_string(&name)
                .is_some();
        Self {
            name,
            entries: GcRefCell::new(ArrayVec::new()),
            megamorphic: Cell::new(false),
            mono_weak: GcRefCell::new(None),
            mono_addr: Cell::new(0),
            mono_holder_addr: Cell::new(0),
            mono_holder_weak: GcRefCell::new(None),
            mono_slot: Cell::new(None),
            mono_epoch: Cell::new(0),
            add: GcRefCell::new(None),
            add_records: Cell::new(0),
            deep: GcRefCell::new(None),
            deep_records: Cell::new(0),
            numeric_name,
        }
    }

    /// HIWAVE PATCH (ic-mono, ic-weak-mono): the slot cached for the site's first shape, when
    /// `shape_addr` is that shape: the address matches and the cached shape is still alive (a dead
    /// one's address may since belong to another shape). For a prototype slot the caller must also
    /// check `mono_holder_addr` against the prototype's shape now (as `get` does).
    ///
    /// HIWAVE PATCH (ic-mono-epoch): "still alive" is the GC epoch unchanged since the shape was last
    /// known alive (no collection, so nothing freed): one load and compare, the shape and its weak
    /// untouched. After a collection the weak is checked once, and a live shape re-records the epoch.
    #[inline(always)]
    pub(crate) fn mono_hit(&self, shape_addr: usize) -> Option<Slot> {
        let addr = self.mono_addr.get();
        if addr == 0 || addr != shape_addr {
            return None;
        }
        let epoch = boa_gc::gc_epoch();
        if self.mono_epoch.get() != epoch {
            if !self.mono_alive_on_hit() || !self.mono_holder_alive() {
                return None;
            }
            self.mono_epoch.set(epoch);
        }
        self.mono_slot.get()
    }

    #[inline(always)]
    fn mono_alive(&self) -> bool {
        self.mono_weak.borrow().as_ref().is_some_and(WeakShape::is_alive)
    }

    /// HIWAVE PATCH (ic-holder-weak): no holder (an own slot), or a live one. Called only when the
    /// GC epoch has moved since `mono_epoch` (see `mono_hit`): while it has not, no collection has
    /// run, the holder is still alive and still owns `mono_holder_addr`, so the address compare
    /// alone is sound; after a collection this weak check comes first, so a dead holder (whose
    /// address another shape may now have) never matches. The same invariant as `Holder::valid`.
    #[inline]
    fn mono_holder_alive(&self) -> bool {
        self.mono_holder_addr.get() == 0 || self.mono_holder_weak.borrow().as_ref().is_some_and(WeakShape::is_alive)
    }

    /// `mono_alive` on the hit path, counted (vm-stats) so a test can see how often a hit pays it.
    #[inline(always)]
    fn mono_alive_on_hit(&self) -> bool {
        crate::vm::stats::count_ic_mono_weak_check();
        self.mono_alive()
    }

    /// HIWAVE PATCH (ic-mono): the prototype shape a prototype-slot hit requires (see `mono_hit`).
    #[inline(always)]
    pub(crate) fn mono_holder_addr(&self) -> usize {
        self.mono_holder_addr.get()
    }

    fn mono_set(&self, shape: &Shape, weak: WeakShape, slot: Slot, holder: Option<&Holder>) {
        *self.mono_weak.borrow_mut() = Some(weak);
        *self.mono_holder_weak.borrow_mut() = holder.map(|h| h.weak.clone());
        self.mono_addr.set(shape.to_addr_usize());
        // HIWAVE PATCH (ic-mono-epoch): the shape is alive now (the caller holds it).
        self.mono_epoch.set(boa_gc::gc_epoch());
        self.mono_holder_addr.set(holder.map_or(0, |h| h.addr));
        self.mono_slot.set(Some(slot));
    }

    fn mono_clear(&self) {
        self.mono_addr.set(0);
        self.mono_holder_addr.set(0);
        self.mono_slot.set(None);
        *self.mono_weak.borrow_mut() = None;
        *self.mono_holder_weak.borrow_mut() = None;
    }

    /// HIWAVE PATCH (ic-exotic-get): whether a read that hits this cache on `object` is what
    /// `object`'s [[Get]] would do. The cache is keyed on shape, and an exotic object can share an
    /// ordinary object's shape (a Proxy made from `{}`, a typed array and an object created from its
    /// prototype). An ordinary [[Get]] always is; a typed array's and an arguments object's are for
    /// a name that is not numeric (they differ from the ordinary one only for numeric names); a
    /// Proxy's (its `get` trap) and a module namespace's never are.
    #[inline(always)]
    pub(crate) fn hit_is_get(&self, object: &crate::JsObject) -> bool {
        type Get = fn(
            &crate::JsObject,
            &PropertyKey,
            crate::JsValue,
            &mut crate::object::internal_methods::InternalMethodPropertyContext<'_>,
        ) -> crate::JsResult<crate::JsValue>;
        let get = object.vtable().__get__;
        let ordinary: Get = crate::object::internal_methods::ordinary_get;
        if std::ptr::fn_addr_eq(get, ordinary) {
            return true;
        }
        let typed_array: Get = crate::builtins::typed_array::object::typed_array_exotic_get;
        let arguments: Get = crate::builtins::function::arguments::arguments_exotic_get;
        !self.numeric_name
            && (std::ptr::fn_addr_eq(get, typed_array) || std::ptr::fn_addr_eq(get, arguments))
    }

    pub(crate) fn set(&self, shape: &Shape, slot: Slot) {
        if self.megamorphic.get() {
            return;
        }

        // HIWAVE PATCH (ic-holder): a prototype slot is cached with the prototype's shape (see
        // `CacheEntry::holder`). Not on a receiver in dictionary mode: a unique shape takes a new
        // own property in place, without a new shape, so an entry keyed on it would keep answering
        // from the prototype after the receiver gains an own property that shadows it.
        let holder = if slot.attributes.contains(SlotAttributes::PROTOTYPE) {
            if shape.is_unique() {
                return;
            }
            let Some(prototype) = shape.prototype() else {
                return;
            };
            let prototype = prototype.borrow();
            Some(prototype.shape().clone())
        } else {
            None
        };

        // HIWAVE PATCH (ic-holder): the slot was taken when the lookup found the property, but
        // the shapes are taken now, after any getter or setter it ran; one that redefined or
        // deleted its own property leaves a slot that the current shape no longer has there. Cache
        // only if the name still resolves to that slot, with the same attributes, in the shape of
        // the object that holds it.
        let key = PropertyKey::from(self.name.clone());
        let found = holder.as_ref().unwrap_or(shape).lookup(&key);
        let same = |a: SlotAttributes| a.difference(SlotAttributes::INLINE_CACHE_BITS);
        if !found.is_some_and(|found| {
            found.index == slot.index && same(found.attributes) == same(slot.attributes)
        }) {
            return;
        }
        // HIWAVE PATCH (ic-holder): and for a prototype slot, the receiver must still lack the
        // name. A prototype accessor that defines it on the receiver (a memoising getter) gives the
        // receiver a new shape that has it; an entry keyed on that shape would skip the own property.
        if holder.is_some() && shape.lookup(&key).is_some() {
            return;
        }

        let mut entries = self.entries.borrow_mut();

        // HIWAVE PATCH (ic-set-dedupe): one entry per shape. A site that is filled again for a
        // shape it already has (a getter or setter that runs the same site, once per level of
        // recursion; or any fill that follows a hit that fell through) updates that entry. Pushed
        // as new, five fills of one shape would use all four slots and make the site megamorphic
        // for every receiver.
        let shape_addr = shape.to_addr_usize();
        if let Some(entry) = entries
            .iter_mut()
            .find(|e| e.shape.upgrade().is_some_and(|s| s.to_addr_usize() == shape_addr))
        {
            entry.slot = slot;
            entry.holder = holder.as_ref().map(Holder::new);
            // HIWAVE PATCH (ic-mono): the fast check mirrors this entry if it is the first shape.
            if self.mono_addr.get() == shape_addr {
                self.mono_set(shape, entry.shape.clone(), slot, entry.holder.as_ref());
            }
            return;
        }

        // HIWAVE PATCH (ic-mono): the site's first shape also gets the one-compare check, and so
        // does the next one filled after it died (ic-weak-mono), so a site does not lose the
        // fast path for good.
        let weak: WeakShape = shape.into();
        if entries.is_empty() || self.mono_addr.get() == 0 || !self.mono_alive() {
            let h = holder.as_ref().map(Holder::new);
            self.mono_set(shape, weak.clone(), slot, h.as_ref());
        }
        // Add a new entry if there's space.
        if entries
            .try_push(CacheEntry {
                shape: weak,
                holder: holder.as_ref().map(Holder::new),
                slot,
            })
            .is_err()
        {
            // Polymorphic cache is full, transition to megamorphic.
            self.megamorphic.set(true);
            entries.clear();
            self.mono_clear();
        }
    }

    /// Returns the cached `(Shape, Slot)` if a matching shape exists in the inline cache.
    ///
    /// Opportunistically cleans up stale weak shape references during lookup.
    pub(crate) fn get(&self, shape: &Shape) -> Option<(Shape, Slot)> {
        if self.megamorphic.get() {
            return None;
        }
        crate::vm::stats::count_ic_list_lookup();

        let mut entries = self.entries.borrow_mut();
        let mut i = 0;
        let mut result = None;
        let shape_addr = shape.to_addr_usize();

        while i < entries.len() {
            if let Some(upgraded) = entries[i].shape.upgrade() {
                if upgraded.to_addr_usize() == shape_addr {
                    // HIWAVE PATCH (ic-holder): a prototype entry hits only while the prototype
                    // still has the shape it had when the entry was made; otherwise the entry is
                    // stale for good and goes.
                    if let Some(holder) = &mut entries[i].holder {
                        // HIWAVE PATCH (ic-holder-weak): the address compare is sound only while
                        // the holder lives; a dead one makes the entry stale.
                        let fresh = holder.valid()
                            && upgraded.prototype().is_some_and(|prototype| {
                                holder.addr == prototype.borrow().shape().to_addr_usize()
                            });
                        if !fresh {
                            entries.swap_remove(i);
                            // HIWAVE PATCH (ic-mono): and the fast check, if it mirrored this entry.
                            if self.mono_addr.get() == shape_addr {
                                self.mono_clear();
                            }
                            break;
                        }
                    }
                    result = Some((upgraded, entries[i].slot));
                    break;
                }
                i += 1;
            } else {
                // Opportunistically clean up stale weak shapes.
                entries.swap_remove(i);
            }
        }

        result
    }
}
