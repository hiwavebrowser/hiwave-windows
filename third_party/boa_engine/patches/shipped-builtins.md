# Patch: built-ins Chrome 148 ships, without `experimental` (`shipped-builtins`)

**Why.** `Array.fromAsync`, `Error.isError` and `Atomics.pause` are in Chrome for Testing 148.0.7778.216, and
Boa had each behind its `experimental` feature, so a page saw `undefined` (test262 failed 186 `Array.fromAsync`
runs with "not a callable function"). The rest of `experimental` stays off: it also holds proposals Chrome 148
does not ship (`Promise.allKeyed`, `Iterator.prototype.includes`, `import.defer`).

**What.** The `#[cfg(feature = "experimental")]` gates are removed from `Array.fromAsync` (`builtins/array/mod.rs`,
the `from_async` module), `Error.isError` (`builtins/error/mod.rs`), `Atomics.pause` (`builtins/atomics/mod.rs`)
and `JsPromise::await_native` (`object/builtins/jspromise.rs`, which `Array.fromAsync` awaits through).
`Atomics.pause` also takes a negative count as zero spins: Chrome 148 does not throw for `Atomics.pause(-1)`, where
the newer spec text throws a `RangeError`.

**Tests.** `crates/rustkit-js/tests/shipped_builtins.rs` (13 cases, Chrome for Testing 148.0.7778.216;
`docs/diagnostics/2026-12-14/boa-shipped-builtins-probe.mjs`), red before this change (13 of 13 differ) and green
after. test262 (pin `2e58f87d8`): the `Array.fromAsync`, `Error.isError` and `Atomics.pause` runs that failed now pass.
