# Patch: a comparator that is `a - b` is not called for two Numbers (`sort-diff`)

**Why.** `Array.prototype.sort` with a comparator costs one native-to-script call per comparison
(about 200 ns each; 100,000 numbers make about 1.5 million calls). The sort itself costs the same as a
plain loop making those calls, so the cost is the call. A comparator that is exactly `return a - b`
(or `b - a`) over its two plain parameters does nothing else: for two Numbers it computes their
difference, with no side effect.

**What.** The bytecompiler marks a function (not async, generator or method) whose parameter list is
two plain identifiers and whose body is one `return a - b` or `return b - a`, parentheses allowed
(`CodeBlockFlags::NUMERIC_DIFF`, `NUMERIC_DIFF_SWAPPED`). `Array.prototype.sort` and `toSorted` read the
flag once; `compare_array_elements` computes the difference itself when both elements are Numbers and
calls the function otherwise (strings, objects with `valueOf`, BigInts, anything else). The result is
treated as `ToNumber(call)` is: NaN counts as equal. `TypedArray.prototype.sort` is not changed.

**Pin.** `crates/rustkit-js/tests/sort_numeric_difference.rs`: 19 answers equal Chrome's (numbers,
Infinity, NaN, -0, mixed strings, holes, `undefined`, BigInt, objects with `valueOf`, defaults and
other shapes that must still be called), and an opcode budget in a child process (4000 numbers: 17
opcodes with `a - b` or `b - a`, 510,293 for `a - b + 0`, 383,709 when half the elements are strings).
Red without the fast path (425,247).
The budget is under 100 opcodes (measured 17). Forms that look like `a - b` but are not an ordinary
function (class constructor, bound function, Proxy with an `apply` trap, object-literal method, generator,
async function) are pinned to Chrome's answers in the same file.

**Turn budget.** A compared pair that takes the fast path makes no call, and a call is where the interrupt
word is read, so the fast path reads it itself (`Context::check_interrupt`, one relaxed load) before each
difference. `crates/rustkit-js/tests/sort_numeric_difference_stop.rs`: a 3,000,000-number `sort` and
`toSorted` (about 4 s to finish) are stopped by the word set 100 ms in, and end within 2 s of it. Red
before the check (the sort ran to its end). A sort with no comparator, and `TypedArray.prototype.sort`,
make no call or check either way and are not changed here.
