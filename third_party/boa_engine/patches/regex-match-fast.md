# Patch: a global match runs the matcher in one loop; a substring reuses the kept input copy (`regex-match-fast`, `regex-input-slice`)

**Why.** JetStream's WSL subtest ran past the stress gate's 600 s cut in headless JetStream
(JETSTREAM-WSL-HANG). It is not a hang: in the bare runtime (`jsbench`, develop f1d0c316, legion5) one
WSL iteration took 291 s against 19 s in V8 Ignition (node 22 `--jitless`). Its `prepare()` (lexing and
parsing the WSL standard library) took 92.6 s against 3.1 s; timed per pass and per lexer method, 73.7 s
of it was `Lexer.lineNumberForIndex`, which counts newlines with `text.substring(0, index).match(/\n/g)`
for every backtracking scope (25,555 calls).

- `RegExp.prototype[@@match]` with `g` ran `RegExpExec` per match and built a full exec result each time
  only to read its element 0: ~0.93 us per match here, ~26 ns in Ignition.
- The lexer also tests anchored regexps against `text.substring(index)` for each token. Each substring is
  a new string, so it missed the kept UCS-2 copy of the Latin-1 input (`regex-input-copy`) and was copied
  whole: 8,192 tokens over 16,384 characters allocated 274 MB.

**What.**
- `regex-match-fast` (`builtins/regexp/mod.rs`): when the RegExp's one own property is a writable
  `lastIndex` and its prototype owns the original `exec`, `flags` getter and flag getters
  (`unmodified_for_match`; `NativeFunction::is_fn_ptr` recognises a built-in), nothing but the result is
  observable, and `fast_global_match` runs the matcher in one loop: one UCS-2 copy of a Latin-1 input, no
  result object per match, the interrupt word read each step (as each step's `exec` call would). It
  leaves `lastIndex` 0 and the legacy statics at the last match, as the spec loop does. Anything else
  (an own `exec`, a changed prototype method or getter, a frozen RegExp, a subclass) takes the spec loop.
- `regex-input-slice` (`latin1_as_ucs2`): a substring shares its parent's storage, so when the input's
  Latin-1 bytes lie inside the kept string's, its units are that range of the kept copy (`Ucs2Input`);
  the kept string holds the storage alive.

**Cost.** legion5, `jsbench` release: 75k newline matches 72.5 -> 11.3 ms (Ignition 1.9); WSL `prepare()`
92.6 -> 29.2 s, the whole WSL iteration 291 -> 230 s (Ignition 19 s). What is left is spread evenly over
WSL's passes at 8-15x Ignition (the interpreter's general cost, JIT plan S0), no single pass out of line.

**Pins.** `crates/rustkit-js/tests/native_loop_limits.rs`: a global match allocates under 256 bytes per
match (358 before, 170 after); a tokenizer over substrings under 32 MiB (274 MB before).
`crates/rustkit-js/tests/regexp_match_fast.rs`: matches, `lastIndex`, legacy statics, empty and Unicode
matches, sticky, and the five cases that must take the spec loop, against Chrome for Testing
148.0.7778.216. Both run in rustkit-js's integration tests.
