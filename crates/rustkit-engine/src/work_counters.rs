//! P4 work counters (perf-measurement track, owner 2026-12-02): counts of the work the engine did on
//! one thread, the same on every run of the same input on any machine, so a per-batch gate can
//! compare work instead of wall-clock time. Numbers only, never page content.
//!
//! On with the interpreter's counters (`RUSTKIT_WORK_COUNTERS=1`, or `RUSTKIT_VM_STATS=1`: whenever
//! [`rustkit_js::bytecode_ops`] counts), read once per process; [`work_counters`] is `None` with them
//! off. Every engine count is taken at a coarse point (a style build, a document layout, a display
//! list), behind one cached flag test; the interpreter's and the collector's counts are Boa's
//! (HIWAVE PATCH (work counters)), and boxes laid out is rustkit-layout's existing per-thread visit
//! count. The counters are running totals that are never reset: read them before and after and take
//! [`WorkCounters::since`].

use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::sync::OnceLock;

/// The work done on one thread so far (see the module docs). Wrapping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCounters {
    /// Bytecode ops the interpreter ran.
    pub bytecode_ops: u64,
    /// Values the garbage collector allocated, and the bytes they took.
    pub gc_allocations: u64,
    pub gc_allocated_bytes: u64,
    /// Garbage collections run.
    pub gc_collections: u64,
    /// The bytes each collection left alive, summed (the heap the collections marked), and the most
    /// any one collection left alive since the thread started (a maximum: [`WorkCounters::since`]
    /// keeps it as it is). A leak moves these, not the allocations.
    pub gc_survivor_bytes: u64,
    pub gc_peak_survivor_bytes: u64,
    /// The bytes left alive by one full collection a capture runs at its end, while its view still
    /// lives, after the other counters were read ([`work_counters_final_collection`]): the live
    /// GC heap the page leaves. A dropped frame's realm that something keeps shows here. An
    /// absolute figure, which [`WorkCounters::since`] keeps. Absent (`None`, not serialized) where
    /// no final collection ran, such as a capture that failed or returned early, so a gate never
    /// reads a missing collection as a drop to 0.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub gc_final_live_bytes: Option<u64>,
    /// Style builds: full box-tree builds (style and boxes are one walk), restyle and splice builds,
    /// pointer restyles.
    pub style_recalcs: u64,
    /// Elements whose style was computed (cascades run; a reused tree or a memoized style is none).
    pub elements_restyled: u64,
    /// Layout passes over a document: full passes (a scrollbar change takes another) and
    /// incremental relayouts.
    pub layout_passes: u64,
    /// Boxes laid out: rustkit-layout's entry-point calls, so a box laid out twice counts twice.
    pub boxes_laid_out: u64,
    /// Display lists built, and the items (commands) in them.
    pub display_lists: u64,
    pub display_items: u64,
}

impl WorkCounters {
    /// What was added since `before` (an earlier reading on the same thread).
    #[must_use]
    pub fn since(&self, before: &Self) -> Self {
        Self {
            bytecode_ops: self.bytecode_ops.wrapping_sub(before.bytecode_ops),
            gc_allocations: self.gc_allocations.wrapping_sub(before.gc_allocations),
            gc_allocated_bytes: self
                .gc_allocated_bytes
                .wrapping_sub(before.gc_allocated_bytes),
            gc_collections: self.gc_collections.wrapping_sub(before.gc_collections),
            gc_survivor_bytes: self
                .gc_survivor_bytes
                .wrapping_sub(before.gc_survivor_bytes),
            gc_peak_survivor_bytes: self.gc_peak_survivor_bytes,
            gc_final_live_bytes: self.gc_final_live_bytes,
            style_recalcs: self.style_recalcs.wrapping_sub(before.style_recalcs),
            elements_restyled: self
                .elements_restyled
                .wrapping_sub(before.elements_restyled),
            layout_passes: self.layout_passes.wrapping_sub(before.layout_passes),
            boxes_laid_out: self.boxes_laid_out.wrapping_sub(before.boxes_laid_out),
            display_lists: self.display_lists.wrapping_sub(before.display_lists),
            display_items: self.display_items.wrapping_sub(before.display_items),
        }
    }
}

/// The engine's own counts (style, layout, display list) on one thread.
#[derive(Clone, Copy, Default)]
pub(crate) struct EngineCounts {
    pub(crate) style_recalcs: u64,
    pub(crate) elements_restyled: u64,
    pub(crate) layout_passes: u64,
    pub(crate) display_lists: u64,
    pub(crate) display_items: u64,
    /// Style builds that built the whole box tree (no splice of what script wrote): the frame log's
    /// full rebuilds (SCROLL-LAG). Not one of the gate's counters.
    pub(crate) full_builds: u64,
    /// rustkit-layout's layout visits, filled in by [`engine_counts`] (not counted here).
    pub(crate) boxes_laid_out: u64,
}

impl EngineCounts {
    /// What was added since `before` (an earlier reading on the same thread).
    pub(crate) fn since(&self, before: &Self) -> Self {
        Self {
            style_recalcs: self.style_recalcs.wrapping_sub(before.style_recalcs),
            elements_restyled: self.elements_restyled.wrapping_sub(before.elements_restyled),
            layout_passes: self.layout_passes.wrapping_sub(before.layout_passes),
            display_lists: self.display_lists.wrapping_sub(before.display_lists),
            display_items: self.display_items.wrapping_sub(before.display_items),
            full_builds: self.full_builds.wrapping_sub(before.full_builds),
            boxes_laid_out: self.boxes_laid_out.wrapping_sub(before.boxes_laid_out),
        }
    }
}

thread_local! {
    static COUNTS: Cell<EngineCounts> = const {
        Cell::new(EngineCounts {
            style_recalcs: 0,
            elements_restyled: 0,
            layout_passes: 0,
            display_lists: 0,
            display_items: 0,
            full_builds: 0,
            boxes_laid_out: 0,
        })
    };
}

#[cfg(test)]
thread_local! {
    static FORCED: Cell<bool> = const { Cell::new(false) };
}

/// Whether the counters are on: whenever the interpreter counts (read once per process).
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    let on = *ON.get_or_init(|| rustkit_js::bytecode_ops().is_some());
    #[cfg(test)]
    let on = on || FORCED.with(Cell::get);
    on
}

/// Add to this thread's engine counts, with the counters on; one cached flag test with them off.
/// Called at coarse points only (a style build, a cascade, a document layout, a display list).
#[inline]
pub(crate) fn count(f: impl FnOnce(&mut EngineCounts)) {
    // The frame log (SCROLL-LAG) reads the same counts per frame.
    if on() || crate::frame_log::enabled() {
        COUNTS.with(|c| {
            let mut v = c.get();
            f(&mut v);
            c.set(v);
        });
    }
}

/// This thread's engine counts so far, with the boxes laid out: the frame log's per-frame counters
/// (counted while the work counters or the frame log are on; 0 otherwise).
pub(crate) fn engine_counts() -> EngineCounts {
    let mut e = COUNTS.with(Cell::get);
    e.boxes_laid_out = rustkit_layout::layout_visits();
    e
}

/// The work done on this thread so far, with the work counters on; `None` with them off.
pub fn work_counters() -> Option<WorkCounters> {
    if !on() {
        return None;
    }
    let e = COUNTS.with(Cell::get);
    // With the interpreter's counters off (a test forcing the engine's on), its counts read 0.
    let gc = rustkit_js::gc_work().unwrap_or_default();
    Some(WorkCounters {
        bytecode_ops: rustkit_js::bytecode_ops().unwrap_or(0),
        gc_allocations: gc.allocations,
        gc_allocated_bytes: gc.allocated_bytes,
        gc_collections: gc.collections,
        gc_survivor_bytes: gc.survivor_bytes,
        gc_peak_survivor_bytes: gc.peak_survivor_bytes,
        gc_final_live_bytes: None,
        style_recalcs: e.style_recalcs,
        elements_restyled: e.elements_restyled,
        layout_passes: e.layout_passes,
        // rustkit-layout's own count of layout entry-point calls (kept whatever the flag).
        boxes_laid_out: rustkit_layout::layout_visits(),
        display_lists: e.display_lists,
        display_items: e.display_items,
    })
}

/// P4 work counters: one full collection now, with the counters on, and the bytes it left alive
/// (the live GC heap); `None` with the counters off. A capture runs it once at its end, while its
/// view still lives, after reading its counters: what a page leaks (a dropped frame's realm kept
/// alive, #1532 and #1558) is what is still alive then.
pub fn work_counters_final_collection() -> Option<u64> {
    if !on() {
        return None;
    }
    // The collector's own count, whatever the interpreter's flag: one collection's survivors.
    Some(rustkit_js::gc_collect_live_bytes().unwrap_or(0))
}

/// Census2x's per-phase counters (docs/design/CENSUS2X_BENCH.md, "HiWave: counters per phase"): with
/// `HIWAVE_BENCH_HOOKS=1` and the work counters on, the page gets `window.__hiwaveBench.snapshot()`,
/// this thread's running totals as an object (numbers only). The bench page takes one between phases
/// and keeps the deltas next to the times. Without the variable, or with the counters off, nothing is
/// defined and the page sees no hook, as in any other browser. The counts are this thread's, so a
/// page sharing its thread with other views (a frame, a second view) reads their work too: a bench
/// page is one top-level view per run.
pub(crate) fn bench_hook_wanted() -> bool {
    on() && std::env::var_os("HIWAVE_BENCH_HOOKS").is_some_and(|v| v == "1")
}

/// The bench hook's host function, before the runtime goes to the bindings. The page-visible wrapper
/// is [`BENCH_HOOK_JS`], run in the page's realm once the bindings exist.
pub(crate) fn register_bench_hook(js: &mut rustkit_js::JsRuntime) -> Result<(), rustkit_js::JsError> {
    js.register_host_function(
        "__hiwave_bench_json",
        0,
        Box::new(|_| {
            let json = work_counters().and_then(|w| serde_json::to_string(&w).ok()).unwrap_or_else(|| "{}".into());
            rustkit_js::JsValue::String(json)
        }),
    )
}

/// Takes the host function out of the page's globals and leaves `window.__hiwaveBench`.
pub(crate) const BENCH_HOOK_JS: &str = "(function (g) { var raw = g.__hiwave_bench_json; \
    try { delete g.__hiwave_bench_json; } catch (e) {} \
    g.__hiwaveBench = { snapshot: function () { return JSON.parse(raw()); } }; })(globalThis); 0";

/// Tests: the counters on for this thread, whatever the environment says (the flag is read once per
/// process, and the engine's test binary runs without it).
#[cfg(test)]
pub(crate) fn force_on_for_this_thread(on: bool) {
    FORCED.with(|f| f.set(on));
}

#[cfg(test)]
mod bench_hook_tests {
    use super::*;

    /// Off: without the variable the hook is not wanted even with the counters on, and a runtime
    /// that never registered it has no `__hiwaveBench` and no host function.
    #[test]
    fn without_the_variable_the_page_has_no_bench_hook() {
        assert_eq!(std::env::var_os("HIWAVE_BENCH_HOOKS"), None, "run this test without the variable in the environment");
        force_on_for_this_thread(true);
        assert!(!bench_hook_wanted(), "counters on is not enough");
        let mut js = rustkit_js::JsRuntime::new().unwrap();
        match js.evaluate_script("typeof __hiwaveBench + ',' + typeof __hiwave_bench_json").unwrap() {
            rustkit_js::JsValue::String(s) => assert_eq!(s, "undefined,undefined"),
            other => panic!("{other:?}"),
        }
        force_on_for_this_thread(false);
    }

    #[test]
    fn the_page_reads_the_threads_counters_through_the_bench_hook() {
        force_on_for_this_thread(true);
        let mut js = rustkit_js::JsRuntime::new().unwrap();
        register_bench_hook(&mut js).unwrap();
        js.evaluate_script(BENCH_HOOK_JS).unwrap();
        count(|c| c.layout_passes += 3);
        let seen = |js: &mut rustkit_js::JsRuntime| match js
            .evaluate_script("var s = __hiwaveBench.snapshot(); s.layout_passes + ',' + typeof s.style_recalcs + ',' + typeof __hiwave_bench_json")
            .unwrap()
        {
            rustkit_js::JsValue::String(s) => s,
            other => panic!("{other:?}"),
        };
        let first = seen(&mut js);
        assert!(first.ends_with(",number,undefined"), "{first}");
        let before: u64 = first.split(',').next().unwrap().parse().unwrap();
        count(|c| c.layout_passes += 2);
        let after: u64 = seen(&mut js).split(',').next().unwrap().parse().unwrap();
        assert_eq!(after - before, 2, "a snapshot is the running total");
        force_on_for_this_thread(false);
    }
}
