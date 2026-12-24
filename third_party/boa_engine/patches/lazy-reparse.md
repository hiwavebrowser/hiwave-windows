# Patch: function bodies compiled at their first call, from their source text (`lazy-reparse`)

**Status.** The mechanism, off by default. `HIWAVE_LAZY_FN` unset: nothing changes. `verify` and `reparse` are for
testing; neither is on in a shipped build, and turning one on by default is a separate change that needs the
real-site board green with it on.

**Files.** `third_party/boa_engine/src/bytecompiler/function.rs` (the mode, the stub, `compile_from_text`,
`CodeBlock::resolved`), `bytecompiler/mod.rs` (`compile_or_stub`), `bytecompiler/declarations.rs` (global function
declarations), `builtins/function/mod.rs` (a call resolves a stub), `builtins/eval/mod.rs` and the `Function`
constructor (their code is compiled whole), `vm/code_block.rs` (two fields), `spanned_source_text.rs`;
`third_party/boa_ast/src/source_text.rs` (a base position and a table of function start positions),
`scope_analyzer.rs` (`analyze_script_in_scope`), `operations/mod.rs` (`contains_outer_only_syntax`);
`third_party/boa_parser` (`Parser::start_at`, the cursor chain that carries it and `record_function_start`, and the
places that note where a function starts: function expressions and declarations, arrows, object methods). Marked `HIWAVE PATCH (lazy-reparse)`.

**Why.** Most functions in a large script are never called, and each is compiled with its script. A stub keeps the
function's metadata and what it needs to compile later, and the compile happens at the first call.

**What.**
- `HIWAVE_LAZY_FN=verify`: eligible functions get a stub that keeps a copy of the tree. The first call compiles
  from the tree (that is what runs) and again from the source text, and compares the two (bytecode, source map,
  registers, constants, bindings, handlers, flags, length). A difference or a failure is counted
  (`boa_engine::bytecompiler::lazy_counts`) and, with `HIWAVE_LAZY_LOG=<file>`, logged with the text.
- `HIWAVE_LAZY_FN=reparse`: the stub keeps no tree. The first call parses the text again (wrapped in `(...)`, or
  `({...})` for a method, with the wrapper neither counted nor collected, so lines, columns and linear positions
  are the original's), analyses scopes against the scope the function was compiled in, and compiles it.
- Eligible: a function expression, an arrow function, an object-literal method, a global function declaration;
  not a generator or async function.
- Not: a method with a computed key (`[expr]() {}`: the key is part of the text but is evaluated around the object,
  so `[this.#p]`, `[new.target]`, `[super.x]`, `[await k]`, `[yield]` would not parse on their own); a class method; a function holding a private name or `import.meta` (valid only around it); an arrow using
  `new.target` or `super` (they are the enclosing function's); a function holding a direct `eval`; anything inside
  `with`, inside eval code, or inside the code of the `Function` constructor; a function whose start the parser did
  not note (module code, a parse made with the flag off).
- The `(` that opens the parameter list is found past comments (`function /* ( */ f(a) {}`).
- A stub carries what other code reads off a function before it is called: length, `this` mode, strictness,
  constructor-ness, and the `sort-diff` flags.
- The full parse still happens with the script, so syntax errors are reported at load as before.

**Cost when off.** One thread-local read per function compiled, and one pointer field on every code block (`lazy`,
`None` unless a stub; the stub's compiled function lives behind it). The parser notes function starts only when a
mode is on (`Parser::record_function_starts`, called by `Script::parse`), so with the flag off no table is built. A
call moves the code block it already holds; only a stub is looked into. The start positions are a table beside the
source text, not a field of every `LinearSpan`: that made `Statement` 224 bytes and failed the `statement-box` pin
(216), which is how this was found.

**Pins.** `crates/rustkit-js/tests/lazy_reparse.rs`: the flag off makes no stub; `verify` finds every text compiles
to the same function; `reparse` runs the same program; an uncalled function is never compiled; each ineligible shape
makes no stub, and each rule was falsified by removing it (private name, `new.target` and `super` in an arrow,
class methods, `with`, eval context, direct eval); the eligible shapes next to them are stubs. The whole of
`rustkit-js` also passes with `HIWAVE_LAZY_FN=verify` and `=reparse` set for every test.
