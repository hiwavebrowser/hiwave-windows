# Patch: an object literal is made from a template of its shape (`obj-literal`)

**What.** `compile_object_literal` (`src/bytecompiler/expression/object_literal.rs`) emitted
`StoreEmptyObject` and one `DefineOwnPropertyByName` per property, each a full
`__define_own_property__` with a built descriptor and a shape transition lookup. A literal whose
properties are all plain data properties with string keys (`name: value`, shorthand `name`; no
`__proto__`, computed key, method, accessor, spread or array-index key) now compiles to its
values, evaluated in source order, then one `StoreObjectLiteral { dst, site, values }`: slot `n` of
the new object's storage takes the register `values[n]`. A repeated key keeps its first slot and
takes its last value, as the defines did (an earlier value for the key is still evaluated). Every
other literal compiles as before.

`CodeBlock::literal_sites` holds one `LiteralSite` per such literal: its keys, and an
`ObjectTemplate` built the first time the site runs in a realm (the realm's ordinary object
template plus the keys, each writable, enumerable and configurable). That is the shared shape the
defines reach, so inline caches see the same shapes either way. The template is kept with its
realm's base shape address; it holds that shape through its shape chain, so the address cannot be
reused while cached, and a site run in another realm rebuilds it. The opcode takes `Reserved1`.
Marked `HIWAVE PATCH (obj-literal)`.

Creating the object after its values is unobservable: no value can reach an object that does not
exist yet, and a throw or a `yield` in a value leaves nothing behind. So the literal writes its
destination only with its last instruction, and `writes_dst_last` (js-perf2 item 6) lets
`x = { ... }` and `var x = { ... }` build it straight into a local's register.

**Values read in place (OBJ-LITERAL-CREATE, 2026-12-02).** A value that is a local variable held in
a register (`local_register_of`, the same test as `compile_expr_operand`) is read from its own
register by the opcode, with no `Move` into a temporary, when it is its key's last value and no
later value can assign that variable (`may_assign_name`, from S0 item 4, #1620): the opcode then
sees the value the variable had when the property was evaluated. A literal of more than
`OBJECT_LITERAL_TEMPLATE_MAX` (16) properties takes the per-property defines: the opcode keeps
every value live in a register until it runs, and the key and in-place checks are quadratic in the
property count, so a big data literal stays on the old path. Earlier, the literal was `StoreObjectLiteral`,
a `Move` and a `StoreLiteralSlot` per value, and a `Move` into the variable: `o = { a: i, b: i }`
ran 6 opcodes, now 1.

Pins: `crates/rustkit-js/tests/object_literal_opcodes.rs` (opcodes executed per literal, from the
`vm-stats` counters), and `crates/rustkit-js/tests/object_literal.rs`, which runs
`object_literal_probe.js`: key order, attributes, a repeated key, evaluation order, a throw
part-way, a `yield` inside, values read in place next to a later value that assigns (`{ a: x, b:
(x = 2) }`, `x++`, `x = { a: x }`, nested literals, a `yield` that assigns), a TDZ read in a
repeated key's discarded value, a literal from a
function called 1000 times, both `__proto__` forms (shorthand: an own property; string key: the
prototype), and each declined form (array-index keys, `__proto__: v`, an accessor, a computed
symbol key, spread), against Chrome for Testing 148.0.7778.216's result for the same file
(`tools/parity_oracle/object_literal_log.mjs`). A second test runs the same literals in two realms
and back: each takes its own realm's `Object.prototype`.
