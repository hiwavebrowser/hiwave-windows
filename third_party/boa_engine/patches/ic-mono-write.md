# Patch: a monomorphic own-property write is one address compare (`ic-mono-write`)

**What.** `SetPropertyByName`'s cache hit cloned the receiver (`to_object`), looked its shape up with
`InlineCache::get` (a walk of the site's entry list with a weak upgrade per entry) and borrowed the
object twice, on every write. A read site answers the same hit with one address compare
(`ic-mono`). `vm/opcode/set/property.rs`: when the base is the receiver and an object, a hit of the
site's first shape (`mono_hit`) on an own data slot (no `PROTOTYPE`, not an accessor), with ordinary
[[DefineOwnProperty]] (or an array and not its `length`), writes the slot under one mutable borrow.
These are the cached path's own conditions for an own data slot. A set site caches a slot only after
a [[Set]] that succeeded, and freezing an object or making a property read-only gives it another
shape, so a hit is a writable data property. Everything else takes the path it took before.

**Cost.** Against develop a6500714, `jsbench` (release, `run_tiers.py`, steady = median of
iterations 2..6), three interleaved rounds, median of the rounds (Linux x86-64, legion5):
`prop_write_hit` 84.4 -> 63.9 ms per 2M turns (x1.32; about 23.5 -> 13.1 ns per write above the loop,
5.1x -> 2.8x V8 Ignition); richards x1.08, Basic x1.04, UniPoker x1.03 (ranges apart); delta-blue
x0.99 and `proto_method_read` x0.98 (ranges apart, small; the latter path is untouched);
geomean of 16 workloads x1.008.

Pins: `crates/rustkit-js/tests/` `ic_mono_write.rs` (list walks <= 6 for 999 writes, 4 of them the
script's own lookups; alone in its file, the counter is per process), `ic_mono_write_semantics.rs`
(frozen, read-only, setter, non-extensible, Proxy, strict TypeError; value from Chrome for Testing
148.0.7778.216). The Proxy case there never reaches the exotic-[[DefineOwnProperty]] condition (a
Proxy has its own shape, so it never matches the warm one); `array_length_shapes.rs`'s shared-shape
array cases are what exercise that condition, now through `own_slot_written_in_place`, which both the
fast path and the cached path call.
