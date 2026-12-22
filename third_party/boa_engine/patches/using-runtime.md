# Patch: `using` declarations dispose their resources (`using-runtime`)

**Files.** `third_party/boa_engine/src/vm/opcode/dispose.rs` (new), `vm/opcode/mod.rs`,
`vm/mod.rs`, `vm/call_frame/mod.rs`, `vm/code_block.rs`, `vm/flowgraph/mod.rs`,
`vm/opcode/control_flow/throw.rs`, `vm/opcode/control_flow/return.rs`,
`vm/opcode/generator/mod.rs`, `builtins/disposable_stack/mod.rs`,
`bytecompiler/mod.rs`, `bytecompiler/env.rs`, `bytecompiler/jump_control.rs`,
`bytecompiler/function.rs`, `bytecompiler/class.rs`, `bytecompiler/module.rs`,
`bytecompiler/statement/block.rs`, `bytecompiler/statement/loop.rs`,
`bytecompiler/statement/break.rs`, `bytecompiler/statement/continue.rs`,
`bytecompiler/statement/mod.rs`, `third_party/boa_ast/src/statement/iteration/mod.rs`,
`third_party/boa_ast/src/scope_analyzer.rs`, `third_party/boa_ast/src/operations/mod.rs`,
`third_party/boa_parser/src/parser/statement/iteration/for_statement.rs`,
`third_party/boa_parser/src/parser/statement/declaration/tests.rs`,
`third_party/boa_parser/src/parser/statement/declaration/lexical.rs`,
`third_party/boa_parser/src/parser/statement/declaration/mod.rs`,
`third_party/boa_parser/src/parser/expression/primary/mod.rs`.

**What.** A `using` declaration now calls `AddDisposableResource` with the sync hint before the
binding is initialized, and `DisposeResources` runs last to first when the block, function body,
class constructor, static block, module, classic `for` head, or `for-of` iteration ends. The
disposal stack lives on the call frame, so a generator `yield` keeps the resource until the
generator finishes. A block whose bindings are all local still gets a disposal stack, because
that block has no runtime environment. `null` and `undefined` are unused. A non-object, or an
object with no callable `Symbol.dispose`, is a `TypeError`. A throw from the body still disposes,
and a later disposer throw is chained as `SuppressedError`, including when the body already threw.
A throw from a callee still disposes the caller's `using` stacks. `break`, `continue`, `return`, and a
caught throw dispose the stacks opened inside the jump or the handler. A return records
`DisposeScopes` only when the dispose count is greater than zero, so an ordinary
`return` with no open `using` stack still uses the `ReturnRegister` fast path. A `using` binding is
immutable, so an assignment to it is a `TypeError`.

A `for (using x of ...)` body handler is pushed before that iteration's dispose stack, so a body
throw disposes the iteration with the pending completion. The normal-path `DisposeScope` sits after
that handler, so a disposer throw does not re-enter it. That throw still closes the iterator, then
rethrows. A disposer call clears the return value, so `DisposeScope` and the unwind dispose keep
that value. That covers a `return` that disposes through a jump record, including a generator
`return` through `finally` and an async generator `return`.

A `finally` block runs while the throw it will rethrow stays pending. A nested call that returns
leaves that throw pending. A `return` from the frame that owns the throw discards it, so
`finally { return ... }` still wins over the earlier throw.

`for (using x of ...)` parses. A `using` declaration in a `for-in` head is a SyntaxError.
`for (using x = ...)` parses. A classic `for (using x; ; )` is a SyntaxError, because
`using` is a constant declaration and each binding needs an initializer. `using` in a for head is a declaration only when the next token
is a BindingIdentifier on the same line. `for (using of iterable)` keeps `using` as an
identifier. A classic `for (using of = value; ; )` is a declaration whose binding name is `of`.
Primary expressions accept `using` as an identifier. A for head that starts with `await using`
is a SyntaxError until async disposal exists, including `for (await using x of ...)`,
`for (await using x = ...)`, and `for (await using of of ...)`. `for (await using; false; )`
in an async function keeps `using` as an identifier. The three upstream `boa_parser` tests that
parsed a top-level script `using` declaration now parse a module, because a script rejects that
declaration.

A non-callable `Symbol.dispose` throws `TypeError` whose message names that symbol, matching
Chrome. The same check names `Symbol.asyncDispose` on the async path.

**Not changed.** Block and function `await using` still skip async dispose. That needs `await`
and is a separate row.

**Pin.** `crates/sg-engine/src/tests.rs`: disposal at block exit, and `using x = 1` is a
`TypeError`. The same file also pins that both `await using` for heads are a SyntaxError, that a
non-callable `Symbol.dispose` names that symbol, that a `for (using x of ...)` disposer throw is
caught, that a body throw plus a disposer throw is a `SuppressedError` that keeps the body error,
that generator `return(9)` keeps the value after disposal, that a generator `return(3)` through
`finally` keeps the value, that an async generator `return(9)` keeps the value, and that
`for (using = 0; ; )`, `for (using in ...)`, `for (using of ...)`, and `for (using(); ; )`
keep `using` as an identifier, and `for (using x; ; )` is a SyntaxError, and that a `return` still disposes a function-body `using`, including a `return` from inside a loop. Chrome 159.0.8154.108 agrees on
the runtime cases, on last-to-first order, on dispose after `break`, `continue`, `return`, and a
throw, and on `for (using x of ...)` disposing each iteration. Chrome still parses the
`await using` for heads. `crates/rustkit-js/tests/using_bindings.rs` now holds the
`for (using x of ...)` case.

**test262.** These runs passed while an `await using` for head parsed, and they fail now that
the head is a SyntaxError:
`test/language/statements/await-using/syntax/await-using-invalid-assignment-next-expression-for.js`
(sloppy and strict),
`test/language/statements/await-using/syntax/await-using-invalid-assignment-statement-body-for-of.js`
(sloppy and strict),
`test/language/statements/await-using/syntax/await-using-valid-for-await-using-of-of.js`
(sloppy and strict),
`test/language/statements/for-of/head-await-using-bound-names-fordecl-tdz.js`
(sloppy and strict),
`test/language/statements/for-of/head-await-using-fresh-binding-per-iteration.js` (module).
The `await-using` initializer tests that dispose inside those for heads were already failing.
Negative parse tests such as `head-await-using-bound-names-in-stmt.js` still see a SyntaxError.
