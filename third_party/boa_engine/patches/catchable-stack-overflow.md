# Patch: a catchable stack overflow (STR-10)

Opt in with `RuntimeLimits::set_catchable_stack_overflow(true)` (off by default, so upstream's tests
keep their uncatchable `RuntimeLimitError::Recursion`; the page runtime, `JsRuntime::new`, turns it
on). Running out of call frames or operand-stack slots then throws a `RangeError` ("Maximum call
stack size exceeded") that `try`/`catch` sees. Host re-entry (`host_recursion`) stays uncatchable.
Second change, in `handle_throw` (always on): when a caller's `catch` takes an exception from a
callee, the unwound callee's stack values are dropped, as its return would; they stayed until the
caller returned, so a caught overflow left ~64K slots behind and the next call hit the slot limit.
Pin: `crates/rustkit-js/tests/stack_overflow_catchable.rs`. The vendored crate's own `vm::tests`
are not in the workspace and were not run here.
