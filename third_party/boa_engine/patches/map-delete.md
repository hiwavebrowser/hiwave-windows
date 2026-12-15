# Patch: a Map or Set delete is O(1) (`map-delete`)

**What.** `OrderedMap::remove` and `OrderedSet::delete` (`src/builtins/{map/ordered_map,set/ordered_set}.rs`)
`shift_remove`d the entry unless the collection was locked by an iterator, moving every later
entry: N deletes cost O(N^2), and 60k deletes cost ~200x the 60k inserts before them. A delete now
always does what the locked path already did: it appends an empty entry and swaps it into the
deleted key's slot, so no later entry moves and the order is kept. Empty entries are dropped
(`compact_if_sparse`) once there are at least 16 of them and they are half the table, and only
while nothing walks the collection by index (lock 0); `unlock` skips its O(n) pass when there is
nothing to drop. A delete is O(1) amortised. Marked `HIWAVE PATCH (map-delete)`.

Since empty entries now exist without a lock, two things that relied on their absence changed:

- `Map::for_each_native` and `Set::for_each_native` (`src/builtins/{map,set}/mod.rs`, the Rust-side
  walk behind `JsMap`/`JsSet::for_each_native` and the `TryFromJs` map conversions) `continue`d
  past an empty entry without advancing their index, which spins forever. They now step past it.
- `Set.prototype.isDisjointFrom`, `isSubsetOf` and `intersection` walk the receiver by index while
  `otherRec.[[Has]]` (user code) may delete from or add to it, and held no lock. They now take one
  (`SetLock`), so a delete leaves an empty entry and compaction waits, which is what the spec's
  walk over `[[SetData]]` describes (before, a delete shifted the entries and the walk skipped
  one). `difference` locks the copy it deletes from while walking it.

**Tests.** `crates/rustkit-js/tests/map_set_delete.rs`: 60k inserts then 60k deletes, front to
back, for a Map and a Set; the delete phase must cost under 25x the insert phase (181-221x before,
0.94-1.11x after, legion5 debug), and three order cases from Chrome for Testing 148.0.7778.216
(`tools/parity_oracle/map_set_delete_cases.json`: order after deletes and re-adds, a delete during
for-of, order after many deletes; green before and after). `map_set_for_each_native.rs`:
`for_each_native` on a Map and a Set with a deleted entry (hung before). test262 `built-ins/Map`,
`Set`, `MapIteratorPrototype`, `SetIteratorPrototype`: 1213 runs, all pass, no flips.
