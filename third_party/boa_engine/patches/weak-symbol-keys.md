# Patch: symbols as weak keys (`weak-symbol-keys`)

**Why.** Chrome for Testing 148.0.7778.216 accepts a symbol that is not in the global registry (`Symbol.for`) as a
`WeakMap` key, a `WeakSet` value, a `WeakRef` target and a `FinalizationRegistry` target or unregister token
(`CanBeHeldWeakly`). Boa threw "expected target argument of type `object`" (57 test262 runs).

**What.** `builtins/weak/mod.rs` adds `WeakKey` (`CanBeHeldWeakly`) and `WeakTable`, the storage `WeakMap` and
`WeakSet` now share: object keys stay in the collector's weak map, symbol keys sit in a side table. `boa_gc` cannot
hold a symbol weakly, so a symbol key lives until it is deleted or the table is dropped; a script cannot tell (a
collector may keep a key as long as it likes) and only a program that keys tables by symbol pays in memory. `WeakRef`
keeps a symbol target strongly, so `deref()` returns it. A `FinalizationRegistry` cell with a symbol target never
fires its callback (allowed: cleanup is optional) but still honours a symbol unregister token. `getOrInsert` and
`getOrInsertComputed` use the same check. `builtins/symbol/mod.rs` adds `is_registered`.

**Tests.** `crates/rustkit-js/tests/weak_symbol_keys.rs` (8 cases, Chrome for Testing 148.0.7778.216;
`docs/diagnostics/2026-12-14/boa-weak-symbol-keys-probe.mjs`), 7 of 8 differ before this change and all pass after.
test262 (pin `2e58f87d8`): the symbol-as-weak-key runs that failed now pass.
