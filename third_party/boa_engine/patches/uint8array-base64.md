# Patch: `Uint8Array` base64 and hex (`uint8array-base64`)

**Why.** Chrome for Testing 148.0.7778.216 ships `Uint8Array.fromBase64`, `Uint8Array.fromHex` and
`Uint8Array.prototype.{toBase64, toHex, setFromBase64, setFromHex}`. Boa had none of them, so a page saw
`undefined` (126 test262 runs).

**What.** `builtins/typed_array/base64.rs` is new: `FromBase64`, `FromHex`, the `alphabet`, `lastChunkHandling`
and `omitPadding` options, and the `{ read, written }` result of the `set*` methods, which write the bytes decoded
before an error and then throw, as the proposal says. `builtins/typed_array/mod.rs` registers the six methods on
`Uint8Array` only (not the other typed arrays) and raises that constructor's storage-slot counts to match.
`Uint8Array` backed by an immutable `ArrayBuffer` is not handled: Chrome 148 does not ship immutable buffers, so the
four `throws-when-target-is-backed-by-immutable-arraybuffer` runs keep failing.

**Tests.** `crates/rustkit-js/tests/uint8array_base64.rs` (12 cases, Chrome for Testing 148.0.7778.216;
`docs/diagnostics/2026-12-14/boa-uint8array-base64-probe.mjs`), 11 of 12 differ before this change and all pass
after. test262 (pin `2e58f87d8`): 124 runs flip to PASS (120 `Uint8Array`, 2 `staging/Uint8Array`, 2 `staging/sm`).
