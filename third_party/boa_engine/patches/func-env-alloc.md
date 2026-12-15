# Patch: a function environment holds its eval-added lists only when a direct eval added a slot (`func-env-alloc`)

**Why.** Every call of a function that needs an environment (a closure captures one of its bindings,
or `this` escapes into an arrow) built a `FunctionEnvironment` that carried two `Vec<bool>` lists
(which slots a direct eval added, which of those were deleted), each allocated at the size of the
binding list. They exist for `eval-var-per-call` and are all `false` in every call that has no
eval. `push_function` was 10.5% inclusive and 8% of GC triggers on yahoo (JS-FUNC-ENV-ALLOC).

**What.** `FunctionEnvironment::{deletable_bindings, deleted_bindings}` become one
`eval_added: RefCell<Option<Box<EvalAdded>>>`. It is `None` while every slot is one the function
was compiled with (no allocation; 16 bytes of the environment instead of 64) and is made by the
first write that adds a slot (`set` past the end, `extend_from_compile`) or by a call whose
environment is sized past the compiled count (`new`). Reads treat `None` as "none deletable,
none deleted"; `delete_binding` of a slot of a `None` list is `false`, as before.

**Tests.** `crates/rustkit-js/tests/function_env_bytes.rs` (a call `f(i)()` of a closure-capturing
function: 472 -> 424 bytes on the collector's heap, bound 440; red before). `eval_var_per_call.rs`
(10 cases against Chrome 148) and the eval, closure and generator suites pin the behaviour.
**Laziness pin.** `eval_lists_made()` (a per-thread counter of the lists made, `rustkit_js::function_env_eval_lists_made`)
stays 0 across 3,000 calls of an environment-bearing function with no eval, and rises for a function whose
direct eval declares a `var`; an environment that made the list eagerly fails the first check.
