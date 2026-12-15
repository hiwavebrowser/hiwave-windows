# Patch: `return <expression>` is one opcode when nothing runs on the way out (`call-path`)

**Why.** CALL-PATH (jit_plan S0-2): a call to an empty one-argument function ran 12
opcodes. Six were the callee's `return a`: the value was pushed to the stack, popped
into a register, copied to the accumulator (`SetAccumulator`), checked
(`CheckReturn`) and returned (`Return`).

**What.** A new opcode, `ReturnRegister { src }`, in the last reserved slot
(`Reserved59`, so no other opcode's byte moves): `SetAccumulator`, then
`CheckReturn`, then `Return`, calling the existing handlers. The bytecompiler
emits it for `return <expression>` when the function is neither async nor a
generator and the return has no jump actions (no `finally` to run, no iterator to
close, no environment to pop); every other return compiles as before. Files:
`src/vm/opcode/mod.rs`, `src/vm/opcode/control_flow/return.rs`,
`src/bytecompiler/statement/mod.rs` (and `return_jump_record_actions` made
`pub(crate)`), with the new opcode's arms in `src/vm/code_block.rs` and
`src/vm/flowgraph/mod.rs`. Marked `HIWAVE PATCH (call-path)`.

**Tests.** `crates/rustkit-js/tests/call_path_opcodes.rs`: 12 opcodes a call before,
8 after. test262 `test/language/statements`, `test/language/expressions`,
`test/language/function-code` and `test/built-ins/GeneratorPrototype` show no flip
against `trench/test262/expectations.txt`.
