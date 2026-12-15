# Patch: a monomorphic property read is one address compare, and borrows its receiver (`ic-mono`, `ic-hit`)

**Why.** JS speed track S0-3 (INLINE-CACHE). A `GetPropertyByName` that hits its
inline cache cost ~365 instructions on legion5 (callgrind, the `prop_read_hit`
micro, empty-loop floor subtracted), 11x V8 Ignition's per-read time. Two parts
of that were pure overhead on the common case of a site that has seen one shape:
`InlineCache::get` borrowed the entry list, upgraded a weak shape per entry and
cloned the matched one (~57), and `base_class` cloned the receiver's handle
(a reference-count increment and decrement on every read).

**What.**
- `src/vm/inline_cache/mod.rs`: the site's first cached shape is also kept as
  its address, slot and (for a prototype slot) its prototype's shape address,
  with a WEAK reference to it (`mono_weak`, a clone of its entry's own weak:
  one ephemeron for both). `mono_hit(addr)` is the address compare plus
  an epoch compare (`ic-mono-epoch`, below); the weak's key is checked only
  after a collection (`WeakShape::is_alive`, no upgrade). It
  mirrors the first entry exactly: updated when that entry's slot is, cleared
  when the entry is dropped as stale or the site goes megamorphic, and refilled
  by the next fill after its shape died. Marked `HIWAVE PATCH (ic-mono)` and
  `(ic-weak-mono)`; `is_alive` is in `object/shape/{mod,shared_shape/mod,
  unique_shape}.rs`.
- Why the weak check is sound: boa_gc clears a dead key's ephemeron
  (`mark_heap`'s pending list, then `finalize_and_clear`) before the same
  collection's sweep frees the key, so a live weak means the address still
  belongs to that shape. The holder's address is sound because the mirrored
  entry's own strong `holder` keeps it alive while the entry exists.
- `src/value/mod.rs`, `inner/nan_boxed.rs`, `inner/legacy.rs`:
  `JsValue::as_object_ref`, a borrowed, never-dropped view of the held object
  (`ObjectRef`, lifetime tied to the value). Marked `HIWAVE PATCH (ic-hit)`.
- `src/vm/opcode/get/property.rs`, `get_by_name`: an object receiver is
  borrowed, not cloned (one fewer handle clone per read: the handler's own
  clone of the register remains); the mono check runs first (a prototype slot also
  needs the prototype's shape now to be the cached one, as `get` checks), and
  anything else takes the old lookup unchanged.
- `src/vm/stats.rs`: `ic_list_lookups`, lookups that walked an entry list,
  counted only with `RUSTKIT_VM_STATS=1`.
- `ic-mono-epoch` (IC-MONO-V2): checking the weak on every hit (#1544) was a
  GcRefCell borrow plus a dependent load into the ephemeron box, and on the Mac
  it cost the whole gain of the one-compare check (batch 152). The mono entry
  now records the GC epoch (`boa_gc::gc_epoch`, the vendored boa_gc's
  `gc-epoch` patch) at which its shape was last known alive. A hit is the
  address compare plus that epoch compare: with no collection since, nothing
  has been freed, so the shape still owns its address. After a collection the
  first hit checks the weak once: alive, it re-records the epoch; dead, it
  misses and the miss path refills the site. `vm/stats.rs`:
  `ic_mono_weak_checks` counts the hit-path weak checks (counters on). Tests:
  `crates/rustkit-js/tests/ic_mono_epoch.rs` (999 in-epoch hits check the weak
  at most 3 times, was 999; after a collection 1-3 checks and the values stay
  right), `gc_epoch.rs` (the epoch contract).

**Cost.** None held: the first version (#1532) kept the shape STRONGLY, and a
shape keeps its prototype through every prune of the root shape's
prototype-transition table (strong prototype key, weak child-shape value), so a
site kept the first prototype it saw, and everything that reaches, for as long
as its code lived. A runner's site that read one object from an iframe kept the
iframe's realm; batch 150 measured four Speedometer workloads 7-29% slower
(IC-POLY-REGRESS). `ic-weak-mono` holds nothing; write sites (filled by
`SetPropertyByName` through `set`) are covered the same way.

**Tests.** `crates/rustkit-js/tests/ic_site_retention.rs` (ic-weak-mono): a
read site does not keep the prototype of an object it read, through a
collection, a prune and a collection; red with the strong hold.
`crates/rustkit-js/tests/ic_mono_hit.rs`: 999 hits on one shape
walk the list at most 3 times (1002 without the patch), each reads its own
object's value, and a second shape still reads right. The existing IC tests
(`ic_set_dedupe.rs` and the rest of rustkit-js) pass unchanged. The
`jsvalue-enum` (legacy) representation is not built by default; it compiles
(`cargo check -p rustkit-js --features boa_engine/jsvalue-enum`, #1532).
`ic_unique_holder.rs` relies on Boa's `TRANSITION_COUNT_MAX` (1024) to make its
1100-property objects unique; with the holder compare removed its two holder
tests go red, which shows they reach a unique holder.
