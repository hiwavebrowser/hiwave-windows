# Patch: a count of JavaScript work (`work count`)

**Why.** A capture's script budget was wall-clock time, so whether a page's later scripts ran
depended on the machine's speed and load (CAPTURE-SCRIPT-BUDGET: walmart's offline replay ran its
scripts in 3.7 s idle and 5.3 to 11 s with every core busy, the 5 s budget between, and its frame
changed with it). A count of the work run is the same on any machine.

**What.** `src/vm/stats.rs`: a thread-local `WORK_UNITS`, `count_work_unit()` and the public
`work_units()` (`boa_engine::vm_stats::work_units`). `src/vm/mod.rs`: `Context::check_interrupt`
counts one unit first. That check runs on every ordinary and native function call and on every
loop back-edge (see the interrupt patch), and in the native loops the interrupt patches reach
(`Array`, `JSON`, `String`, promise and property-key loops). The cost is one thread-local increment
there. Nothing else reads it.

**Use.** `rustkit_js::work_units()`; the engine charges a load's script budget in these units when
`EngineConfig::script_budget_unit_ns` is set (parity-capture sets it).

**Pin.** `parity-capture` `whether_a_later_script_runs_does_not_depend_on_how_long_the_earlier_one_took`
and `rustkit-engine` `a_budget_charged_in_units_of_work_is_spent_by_the_work_and_backed_by_real_time`.

**Counted in a field (WORK-COUNT).** The Mac profile (docs/diagnostics/2026-11-29/regex1_mac_profile.md)
put macOS thread-local access at 5-6% of script time: each access is a function call there, and the
count touched one on every call and back-edge. `WORK_UNITS` is now an `Rc<Cell<u64>>` per thread;
`Vm::work_units` holds a clone taken when the `Vm` is made (`stats::work_counter()`), and
`check_interrupt` increments it as a field. The count is still the thread's (a `Context` never leaves
the thread that made it), so `work_units()` and its readers are unchanged; `count_work_unit()` is gone.
Pinned by `crates/rustkit-js/tests/work_unit_points.rs`: one unit a loop back-edge, and one an
ordinary, method or native call.
