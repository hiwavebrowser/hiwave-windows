# Patch: `DisposableStack`, `AsyncDisposableStack` and `SuppressedError` (`disposable-stack`)

Chrome 148 ships the explicit-resource-management builtins; Boa had `Symbol.dispose` and
`Symbol.asyncDispose` and nothing else (438 test262 runs under `built-ins/DisposableStack`,
`built-ins/AsyncDisposableStack` and `built-ins/SuppressedError`).

**Change.** `builtins/error/suppressed.rs` (the constructor: `error`, `suppressed` and an optional
`message` as non-enumerable own data properties, no `cause`; `SuppressedError::create` for the engine)
and `builtins/disposable_stack/mod.rs`: both stacks share one generic implementation (`use`, `adopt`,
`defer`, `move`, `disposed`, `@@toStringTag`; `dispose` and `@@dispose` are one function on the sync stack,
`disposeAsync` and `@@asyncDispose` on the async one). Sync `DisposeResources` runs the disposers last to
first and chains a throw into a `SuppressedError(error, previous)`. The async one is a promise-driven loop
with the spec's await rules: each disposer's result is awaited, a null or undefined resource costs one tick
unless something awaited, and `use` of an object with only `@@dispose` goes through a wrapper that returns a
promise. Three standard constructors are added to the intrinsics (`suppressed_error`, `disposable_stack`,
`async_disposable_stack`) and bound as globals. `move` makes the new stack from the intrinsic, not NewTarget.

**Cost.** Three more globals and their prototypes per realm.

**Not covered.** `using` and `await using` declarations (a separate row, 278 test262 runs). V8 gives the
`SuppressedError` that `dispose()` creates an own empty `message`; the spec, test262 and this patch do not,
and V8's own `stack` property is Boa-wide, so neither is in the pin.

Pin: `crates/rustkit-js/tests/disposable_stack.rs` (Chrome for Testing 148.0.7778.216, 39 cases:
LIFO order, the error chain, `use` of null, non-objects, missing and non-callable methods, errors on a
disposed stack, `move` ignoring subclasses, the async fallback and its microtask order). Red on develop: 39
of 39 differ. test262: all 438 runs pass, and 38 more in `staging/explicit-resource-management`.
