# Patch: bytecode ops counted for the work-counter gate (`work counters`, P4)

**Why.** The perf-measurement track (Pete, 2026-12-02) gates each batch on deterministic counts of
work over fixed inputs, not wall-clock time. The interpreter's share is the number of bytecode ops
a page runs: the same script on the same input runs the same ops on any machine, at any load.

**What.** `src/vm/stats.rs`: `counting()`, on with the vm-stats counters (`RUSTKIT_VM_STATS=1`) or
alone with `RUSTKIT_WORK_COUNTERS=1` (read once per process), and the public `opcodes_run()`
(`boa_engine::vm_stats::opcodes_run`): the thread's opcode total, wrapping, `None` when not
counting. `src/vm/mod.rs`: `Context::run` takes the counting loop (`run_impl::<true>`, the vm-stats
copy) when `counting()` rather than only when `enabled()`. With only the work counters on, the
vm-stats report stays empty, the inline-cache miss hooks stay off (they test `enabled()`), and no
report file is written (the flush and the thread-end write now also test `enabled()`).

**Cost.** None with both flags off: the run loop is the unchanged `run_impl::<false>`, and `run`
already branched on a once-read flag. With the counters on, the vm-stats per-opcode path without
its miss maps: a thread-local `RefCell` borrow, two increments and a cached `enabled()` read per
opcode. Gate runs that read counts are separate from the runs that time.

**Use.** `rustkit_js::bytecode_ops()`.

**Pin.** `crates/rustkit-js/tests/work_counters.rs` (red first, against a stub returning `None`).
