# Patch: a var declared by one call's direct eval belongs to that call (`eval-var-per-call`)

**Files.** `third_party/boa_ast/src/scope.rs` (`Scope::activation_bindings`),
`third_party/boa_engine/src/environments/runtime/mod.rs` (`push_function`, `find_runtime_binding`),
`third_party/boa_engine/src/environments/runtime/declarative/function.rs` (`new`, `holds_binding`).

**What.** A sloppy direct eval adds its `var`s to the function's compile-time scope, which every call
of the function shares, and grows only the calling environment for them (`extend_from_compile`).

- **Name lookup:** a lookup in a function holding a direct eval found the name in the shared scope
  and used that slot, whether or not this call's eval had declared it. It now takes the slot only
  when this call holds it: a binding the function was compiled with, or one its own eval declared,
  which initializes it. Otherwise it looks further out.
- **Environment sizing (unchanged):** a call's environment is still sized from the scope's current
  count, so every index that code compiled against the shared scope uses, eval code included, is in
  range.
- **New slots:** the slots past the count at the scope's first activation start marked as
  eval-added (deletable), as `extend_from_compile` marks them, so the lookup above can tell them
  apart.
- **Older environments:** an environment created before another call's eval grew the shared scope
  is shorter than the indices code compiled after the growth uses. `get` answers such a slot as
  uninitialized, and `set` adds it, marked eval-added (`FunctionEnvironment::get` / `set`). The
  lexical, global and module environments' `get` / `set` take the same guard (a function with
  parameter expressions keeps its vars in a separate lexical environment). No test here reaches
  those three past their end; the guard is so that no order of calls can.

**Pin.** `crates/rustkit-js/tests/eval_var_per_call.rs`: 10 cases (reads, writes, `typeof`, `delete`,
calls before and after the declaring call), each against Chrome for Testing 148.0.7778.216
(`docs/diagnostics/2026-11-17/eval_var_per_call_cases.json`). Red without the patch: 9 of 10 differed
(wrong value, a wrong ReferenceError, or no answer).
