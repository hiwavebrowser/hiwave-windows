# Patch: Error.prototype.stack getter throws on a non-object this (`error-stack-getter-this`)

**Why.** Spec `get Error.prototype.stack` throws TypeError when `this` is not an Object.
Boa returned `undefined`. test262 `getter-this-not-object.js` expects TypeError. Node v22.20.0
and Chrome 159.0.8154.108 do not expose `Error.prototype.stack` as that accessor, so they are
not the oracle here.

**What.** In `Error::get_stack` (`builtins/error/mod.rs`) a non-object `this` now throws
TypeError. An object without `[[ErrorData]]` still returns `undefined`. An Error instance still
returns a string.

**Tests.** `crates/sg-engine/src/tests.rs`:
`error_prototype_stack_getter_throws_on_non_object_this` and
`error_prototype_stack_getter_returns_undefined_without_error_data`.
test262 pin `2e58f87d8`: `test/built-ins/Error/prototype/stack/getter-this-not-object.js`,
sloppy and strict.
