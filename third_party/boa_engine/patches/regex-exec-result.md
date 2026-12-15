# Patch: an exec result is built from a cached shape (`regex-exec-result`)

**Why.** `RegExpBuiltinExec` made the match array with `ArrayCreate` and then defined `index`,
`input`, `0`, `groups` and every capture one at a time through `[[DefineOwnProperty]]` (each a
descriptor validation, a shape transition and a storage push), and it built the `indices` list
and the match's index pair on every call, with or without the `d` flag. A `sample` of 1M `exec`
calls on the Mac (2026-11-30) had ~80% of the time in that construction and ~10% in the matcher;
`exec` was 7.2x V8's interpreter.

**What.** `src/context/intrinsics.rs`: three templates, `regexp_exec_array` (the array template
then `index`, `input`, `groups`), `regexp_exec_array_with_indices` (then `indices`) and
`regexp_indices_array` (the array template then `groups`), all `WRITABLE | ENUMERABLE |
CONFIGURABLE` like CreateDataPropertyOrThrow. `src/builtins/regexp/mod.rs`: steps 20-34 collect
the match and captures as dense elements and create A from the template in one step; the indices
list and its pairs are made only with `d`; the `groups` object is made as before (named groups
only). Marked `HIWAVE PATCH (regex-exec-result)`.

Observably the same: A is a fresh, extensible array whose own properties (elements, `length`,
`index`, `input`, `groups`, `indices`) have the same keys in the same order and the same
attributes, an unmatched capture is an own property holding undefined, and no setter on
`Array.prototype` runs (CreateDataProperty does not call setters either).

`src/vm/stats.rs`, `rustkit-js` `regexp_exec_result_counts()`: a process-wide count of the
objects exec allocates for its results and the properties it defines on them one at a time, the
pin's counter: relaxed atomic adds like `REGEXP_COMPILES`, no thread-local (a thread-local access
is a call on macOS; R1 nit on #1550). The pin's file holds one test, so nothing else counts meanwhile.

**Pin.** `crates/rustkit-js/tests/regex_exec_result.rs`: 1000 plain execs make at most 1000
allocations and no one-at-a-time defines (3000 and 8000 before); with `d` and a named group no
one-at-a-time defines (13000 before); and 24 cases from Chrome for Testing 148.0.7778.216
(`tools/parity_oracle/regex_exec_result_cases.json`).
