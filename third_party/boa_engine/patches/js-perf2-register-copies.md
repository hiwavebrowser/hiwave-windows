# Patch: fewer register copies in the bytecode compiler (`js-perf2`, item 6)

**Why.** The compiler copied a local variable into a fresh temporary (`Move`) before almost every
use as an operand, updated a `var` local through three copies, and wrote `x = rhs`, `var x = init`
and `x op= rhs` through a temporary and a copy back. On CodeMirror's first parse `Move`,
`PushFromRegister` and `This` were about 32% of the opcodes executed (the `vm-stats` counters).

**What.** Marked `HIWAVE PATCH (js-perf2 item 6)` in `src/bytecompiler/mod.rs` and
`expression/update.rs`, each only where nothing evaluated in between can assign the local
(`may_assign`, shared with `eval-order`):
- member access reads the object and key from a local's own register (`access_get`,
  `emit_get_property_by_name_from`);
- `x++`/`x--` on a mutable non-lexical local (`var`, a parameter) is one in-place `Inc`/`Dec`;
- a statement `x op= rhs` on a mutable register local is one instruction on its register
  (`compile_local_compound_assign`);
- a statement `x = rhs` and `var x = init` compile straight into the local's register when the right
  side writes its destination only with its last instruction (`writes_dst_last`: literals,
  identifiers, arithmetic/bitwise/relational operators, simple member reads, calls, `new`);
- a statement `obj.p = v` / `obj[k] = v` reads object, key and value from locals directly
  (`compile_member_assign_direct`).
Pins: `crates/rustkit-js/tests/compiled_moves.rs` (opcodes executed by a parser-shaped loop, from
the `vm-stats` counters: `Move`s 1460 -> 7, all opcodes 3790 -> 2337) and `eval_order.rs` (1,200
generated programs and 56 hand cases from Chrome 148.0.7778.216).
