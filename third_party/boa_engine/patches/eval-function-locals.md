# Patch: a function in eval code keeps its own locals in registers (`eval-function-locals`)

**Why.** `boa_ast`'s binding-escape analysis (`scope_analyzer.rs`, `BindingEscapeAnalyzer`) starts
eval code with `direct_eval = true` (the eval code's names are looked up at run time) and carried
that flag into every function written in the eval code, so `visit_function_like` called
`escape_all_bindings()` on each of them: every local lived in a declarative environment and every
read and write was a run-time name lookup (`GetName`, `SetNameByLocator`). JetStream's octane-zlib
loads its emscripten (asm.js) zlib through an indirect `eval`; an iteration took ~52 s in `jsbench`
(V8 `--jitless`: ~6 s), and the page's JetStream arm (`--skip WSL`, raised budgets) hit its 600 s
job-queue cap inside it with no progress. The same code from `new Function` was twice as fast.

**What.** `BindingEscapeAnalyzer` gains `eval_code` (true in the eval code's own body, outside every
function). Entering a function there, the function inherits nothing from the eval code's flag:
`direct_eval` becomes the function's own `contains_direct_eval` (which also counts a direct eval in a
function nested in it). Deeper functions inherit as before. A function's locals cannot be reached
from outside it except through its own (or a nested function's) direct eval; an eval elsewhere in
the eval code adds `var`s to the eval's variable scope, whose bindings all escape already, and the
function's free names resolve as before. Marked `HIWAVE PATCH (eval-function-locals)` in
`third_party/boa_ast/src/scope_analyzer.rs`.

**Tests.** `crates/rustkit-js/tests/eval_function_locals.rs`: a function from an indirect eval runs
no more `GetName` than the same function from `new Function` (100003 vs 40001 for 10000 loop turns
before); 14 cases from Chrome for Testing 148.0.7778.216
(`tools/parity_oracle/eval_function_locals_cases.json`): caller locals, eval-declared vars, a
function's own and its inner function's direct eval, a direct eval at the eval code's top adding a
var a function reads, shadowing, `arguments` with defaults, per-iteration `let`, `with`, strict eval,
arrows and methods, an asm.js-style module. test262 (`language/eval-code`, `built-ins/eval`,
`annexB/language/eval-code`, function and arrow code, `arguments-object`, `with`, class statements:
12,543 runs): no new failure against batch 156's runner.
