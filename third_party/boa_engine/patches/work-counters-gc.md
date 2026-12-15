# Patch: the garbage collector's work counted for the work-counter gate (`work counters`, boa_gc, P4 part 2)

**Why.** The perf-measurement track (Pete, 2026-12-02) gates each batch on deterministic counts of
work over fixed inputs. The collector's share: how many values a script allocates and how many
bytes, how many collections run, and how much each collection finds still alive. The same script
on the same input allocates the same boxes of the same sizes on any machine, so collections fall at
the same points and keep the same survivors. A leak (#1532 kept dead iframe realms through an
inline-cache site; #1558 freed them) shows in what survives, not in what is allocated: hence the
survivor counts beside the allocation counts.

**What.** In the vendored boa_gc (`third_party/boa_gc/src/lib.rs`; its own `PATCHES.md` points
here). `GcRuntimeData` gains `allocations` and `allocated_bytes` (bumped beside the existing
`bytes_allocated` add in `Allocator::alloc_gc` and `alloc_ephemeron`: two adds to the struct already
borrowed, no branch), and `survivor_bytes` (the sum, over collections, of the bytes left after the
sweep: the heap each collection marked) and `peak_survivor_bytes` (the most left after any one
collection), set once per collection in `Collector::collect`. `pub fn work_counts()` returns
`WorkCounts { allocations, allocated_bytes, collections, survivor_bytes, peak_survivor_bytes }` for
this thread (`collections` is the count boa_gc already kept). Marked `HIWAVE PATCH (work counters)`.

**Cost.** Two integer adds per allocation into the thread's collector state the allocation already
holds borrowed, and three per collection; no branch and no flag test (a test would cost more than
the adds). Reading the counts is off unless the work counters are on: `rustkit_js::gc_work()`
returns `None` unless `RUSTKIT_WORK_COUNTERS=1` (or `RUSTKIT_VM_STATS=1`).

**Use.** `rustkit_js::gc_work()`; `rustkit_engine::work_counters()`; parity-capture's
`work_counters` object.

**Tests.** `crates/rustkit-js/tests/work_counters_gc.rs` (red first, against a stub returning
`None`): the same script counts the same allocations, bytes and survivors on repeated runs, more
objects count more, a forced collection is one collection and allocates nothing, and survivors
count what a collection kept.
