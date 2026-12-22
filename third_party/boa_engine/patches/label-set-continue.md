# Patch: `continue` by an outer label of a stacked label set (`label-set-continue`)

`a: b: for (...) { continue a; }` hung. A loop in a stacked label set is compiled with its innermost label
only (`compile_labelled` passes `labelled.label()` of the innermost `Labelled` to the loop); the labels in
front of it are jump-info entries of their own. `continue a` found the entry of `a`, not the loop, and a jump
to that entry resumes at the start of the labelled statement: for a `for` loop that runs the initialiser
again, so the loop never ended. Neither the loop limit nor the interrupt stopped it: both are polled at
`IncrementLoopIteration`, which a `for` loop emits in its update step, and a restart through the initialiser
never reaches it. test262 added `labeled-continue-label-set.js` and `labeled-continue-label-set-nested.js`
(2026-12-08); on them the runner spun for 1 h 49 min.

**Change.** `bytecompiler/statement/continue.rs`: the continue target test is `loop_has_label`, which also
accepts a loop when the labelled entries directly below it on the jump-info stack carry the label. `break`
is unchanged (it targets the labelled entry and was right).

**Cost.** None at run time; one short walk over the jump-info stack per labelled `continue`.

**Not covered.** `a: with (o) for (;;) { continue a; }` is a SyntaxError in Chrome 148 (pinned in
`docs/diagnostics/2026-12-16/label-set-continue-throws-cft148.json`, case `withLabel`) and this engine still
accepts it, because `check_labels` has no `with` visitor; it now runs to the loop limit instead of hanging. It
predates this patch, is sloppy mode only, and is left out of the must-throw test on purpose (follow-up row).
The hazard itself: a bytecompiler bug that restarts a `for` loop through its initialiser
still escapes the loop limit and the interrupt.

Pin: `crates/rustkit-js/tests/label_set_continue.rs` (values from Chrome for Testing 148.0.7778.216,
`docs/diagnostics/2026-12-16/label-set-continue-cft148.json`: both labels, nested loops, all five loop kinds,
a three-label set, `continue` through `finally`, `break` by either label). Red on develop: 4 of 6 tests
fail (3 hang, 1 hits the loop limit).
