# Patch: a promise can be marked handled without running page code (`promise-mark-handled`)

**What.** `Promise::mark_as_handled` (`src/builtins/promise/mod.rs`) and the public
`JsPromise::mark_as_handled` (`src/object/builtins/jspromise.rs`): HTML's "mark as handled". They
set `[[PromiseIsHandled]]` with no reaction and no derived promise; a promise already rejected
and not yet handled is first reported to the host as handled (`OperationType::Handle`), as
`PerformPromiseThen` step 11.c does. That is all `PerformPromiseThen` does to the promise itself
(step 12), without steps 3-4 of `then` (`SpeciesConstructor`, `NewPromiseCapability`), which read
the page's `Promise.prototype.constructor` and `Promise[Symbol.species]` and call what they find.
Marked `HIWAVE PATCH (promise-mark-handled)`.

**Why.** rustkit-js marks the engine's own module promises (a module root's load and evaluation)
handled, so their failure is the module's error and never an unhandled rejection
(REALM-RETAINED, #1572). Doing it with `catch` ran a page getter twice per module and, with the
page's constructor made unusable, threw: the promise stayed unhandled and a failing module also
came out as an unhandled rejection (Prometheus's R1 on #1572).

**Tests.** `crates/rustkit-js/tests/engine_promises_page_code.rs`: a page `@@species` getter is not
called while a module root loads and evaluates (ok and failing module), and with
`Promise.prototype.constructor` unusable a failing or throwing module gives no unhandled
rejection (both red with `catch`). test262 `built-ins/Promise`: no flips.
