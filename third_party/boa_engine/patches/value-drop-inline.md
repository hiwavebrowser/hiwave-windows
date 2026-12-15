# Patch: a value drop is one inline compare unless the value owns a heap pointer (`value-drop-inline`)

**Why.** The Mac's `sample` of `micro/call_empty.js` (batch 151 build) had
`drop_in_place<NanBoxedValue>` at 18.7% of the script thread, 17.2% of it self, and handlers that
only ever drop int32s (`handle_inc`, 3.0%) among its callers. The drop was a four-arm match with each
pointer kind's drop inlined, too big for the drop glue to be inlined, so every value drop, an int's
included, was an out-of-line call.

**What.** `src/value/inner/nan_boxed.rs`: `bits::MASK_HEAP` (`MASK_NAN | 0xC << 48`). The four kinds
that own a heap pointer are the tags `0xC..=0xF`, so `value & MASK_HEAP == MASK_HEAP` picks out exactly
them. `Drop` checks that inline, drops an object inline, and sends a string, symbol or bigint to
`drop_heap` (`#[inline(never)]`, the old match). Same semantics as before. Marked
`HIWAVE PATCH (value-drop-inline)`.

**Measured (Windows, release jsbench, develop 91c55568 vs this, interleaved ×3, median of iterations
2-8).** empty_loop -13.2%, call_empty -9.4%, method_call_this -4.4%, alloc_object -2.4%, richards
-4.9%, Babylon -2.9%, hash-map -1.1%. With the object drop out of line as well, Babylon was +3.5%, so
the object drop stays inline.

**Tests.** No new test: nothing observable changes. rustkit-js `cargo test` (289 passed), and test262
`test/language/expressions`, `test/language/statements` and `test/built-ins/{String,Symbol,BigInt,Object,WeakRef,FinalizationRegistry}`
show no flip against `trench/test262/expectations.txt`. The mask could be pinned beside `bits` in
`nan_boxed.rs`'s own test module, but boa_engine's own tests don't build in this vendored setup.
