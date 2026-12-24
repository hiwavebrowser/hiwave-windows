# Patch: escaped class-element modifiers are names (`escaped-class-modifiers`)

**Why.** In Chrome for Testing 148.0.7778.216 an escaped `static` or `async` in a class body is a field or method
name, not the modifier, so a newline separates it from the next element (`a\u0073ync` newline `value() {}` is a field
`async` and a method `value`). An escaped `get` or `set` is a field name before `*` and a SyntaxError before another
element name. Boa threw "keyword must not contain escaped characters" for all of them (96 test262 runs, 56 of which Chrome passes).

**What.** In `ClassElement::parse` (`boa_parser/.../hoistable/class_decl/mod.rs`) the escaped-`static` and
escaped-`async` early errors are gone, so those tokens fall through to the name arm; `a\u0073ync value() {}` on one
line is still a SyntaxError because no `;` separates the two elements. The escaped `get`/`set` ASI cases are
`escaped-get-set-fields`.

**Tests.** `crates/rustkit-js/tests/escaped_class_modifiers.rs` (16 cases, Chrome for Testing 148.0.7778.216;
`docs/diagnostics/2026-12-14/boa-escaped-class-modifiers-probe.mjs`), 4 of 15 differ before and all pass after.
test262 (pin `2e58f87d8`): 56 runs flip to PASS, the 28 files Chrome passes.
