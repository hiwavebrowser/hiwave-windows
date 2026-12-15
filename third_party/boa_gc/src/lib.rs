//! Boa's **`boa_gc`** crate implements a garbage collector.
//!
//! # Crate Overview
//! **`boa_gc`** is a mark-sweep garbage collector that implements a [`Trace`] and [`Finalize`] trait
//! for garbage collected values.
#![doc = include_str!("../ABOUT.md")]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/boa-dev/boa/main/assets/logo_black.svg",
    html_favicon_url = "https://raw.githubusercontent.com/boa-dev/boa/main/assets/logo_black.svg"
)]
#![cfg_attr(not(test), forbid(clippy::unwrap_used))]
#![allow(
    clippy::module_name_repetitions,
    clippy::redundant_pub_crate,
    clippy::let_unit_value
)]

extern crate self as boa_gc;

mod cell;
mod pointers;
mod trace;

pub(crate) mod internals;

use internals::{EphemeronBox, ErasedEphemeronBox, ErasedWeakMapBox, WeakMapBox};
use pointers::{NonTraceable, RawWeakMap};
use std::{
    cell::{Cell, RefCell},
    mem,
    ptr::NonNull,
};

pub use crate::trace::{Finalize, Trace, Tracer};
pub use boa_macros::{Finalize, Trace};
pub use cell::{GcRef, GcRefCell, GcRefMut};
pub use internals::GcBox;
pub use pointers::{Ephemeron, Gc, GcErased, WeakGc, WeakMap};

/// HIWAVE PATCH (gc-epoch): a process-wide count of collections, bumped at the start of every
/// collection on any thread. Nothing is freed outside a collection's sweep, so a reader that saw
/// the same value earlier and sees it again knows no `Gc` it observed alive in between has been
/// freed. One relaxed load to read (a plain load on x86-64 and aarch64): no thread-local access,
/// unlike the thread's own `collections` count. A collection on another thread also bumps it,
/// which only makes readers re-check more often.
static GC_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// HIWAVE PATCH (gc-epoch): the current collection epoch (see [`GC_EPOCH`]).
#[inline]
#[must_use]
pub fn gc_epoch() -> u64 {
    GC_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
}

type GcErasedPointer = NonNull<GcBox<NonTraceable>>;
type EphemeronPointer = NonNull<dyn ErasedEphemeronBox>;
type ErasedWeakMapBoxPointer = NonNull<dyn ErasedWeakMapBox>;

thread_local!(static GC_DROPPING: Cell<bool> = const { Cell::new(false) });
thread_local!(static BOA_GC: RefCell<BoaGc> = RefCell::new( BoaGc {
    config: GcConfig::default(),
    runtime: GcRuntimeData::default(),
    strongs: Vec::default(),
    weaks: Vec::default(),
    weak_maps: Vec::default(),
}));

#[derive(Debug, Clone, Copy)]
struct GcConfig {
    /// The threshold at which the garbage collector will trigger a collection.
    threshold: usize,
    /// The percentage of used space at which the garbage collector will trigger a collection.
    used_space_percentage: usize,
}

// Setting the defaults to an arbitrary value currently.
//
// TODO: Add a configure later
impl Default for GcConfig {
    fn default() -> Self {
        Self {
            // Start at 1MB, the nursary size for V8 is ~1-8MB and SM can be up to 16MB
            threshold: 1_048_576,
            used_space_percentage: 70,
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
struct GcRuntimeData {
    collections: usize,
    bytes_allocated: usize,
    // HIWAVE PATCH (work counters): running totals for the work-counter gate (P4), never reset:
    // values allocated and their bytes, and per collection the bytes its sweep left (summed, and
    // the most). See `work_counts`.
    allocations: u64,
    allocated_bytes: u64,
    survivor_bytes: u64,
    peak_survivor_bytes: u64,
}

/// HIWAVE PATCH (work counters): this thread's collector work so far (see [`work_counts`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkCounts {
    /// Values allocated (`Gc` boxes and ephemerons), wrapping.
    pub allocations: u64,
    /// The bytes those allocations took (their boxes' sizes), wrapping.
    pub allocated_bytes: u64,
    /// Collections run.
    pub collections: u64,
    /// Per collection, the bytes its sweep left alive, summed, wrapping.
    pub survivor_bytes: u64,
    /// The most bytes any one collection left alive.
    pub peak_survivor_bytes: u64,
}

/// HIWAVE PATCH (work counters): this thread's collector work so far: running totals, never reset
/// (take the difference of two readings). The same script allocates the same boxes of the same
/// sizes on every run, so collections fall at the same points and keep the same survivors.
#[must_use]
pub fn work_counts() -> WorkCounts {
    BOA_GC.with(|gc| {
        let r = gc.borrow().runtime;
        WorkCounts {
            allocations: r.allocations,
            allocated_bytes: r.allocated_bytes,
            collections: r.collections as u64,
            survivor_bytes: r.survivor_bytes,
            peak_survivor_bytes: r.peak_survivor_bytes,
        }
    })
}

#[derive(Debug)]
struct BoaGc {
    config: GcConfig,
    runtime: GcRuntimeData,
    strongs: Vec<GcErasedPointer>,
    weaks: Vec<EphemeronPointer>,
    weak_maps: Vec<ErasedWeakMapBoxPointer>,
}

impl Drop for BoaGc {
    fn drop(&mut self) {
        Collector::dump(self);
    }
}

// Whether or not the thread is currently in the sweep phase of garbage collection.
// During this phase, attempts to dereference a `Gc<T>` pointer will trigger a panic.
/// `DropGuard` flags whether the Collector is currently running `Collector::sweep()` or `Collector::dump()`
///
/// While the `DropGuard` is active, all `GcBox`s must not be dereferenced or accessed as it could cause Undefined Behavior
#[derive(Debug, Clone)]
struct DropGuard;

impl DropGuard {
    fn new() -> Self {
        // HIWAVE PATCH (gc-drop-no-tls): counted before the flag is set, so this thread sees a
        // non-zero count whenever its own flag is set.
        SWEEPING.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        GC_DROPPING.with(|dropping| dropping.set(true));
        Self
    }
}

impl Drop for DropGuard {
    fn drop(&mut self) {
        GC_DROPPING.with(|dropping| dropping.set(false));
        // HIWAVE PATCH (gc-drop-no-tls): uncounted after the flag is cleared (see `new`).
        SWEEPING.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// HIWAVE PATCH (gc-drop-no-tls): how many threads hold a [`DropGuard`] (are in a sweep or a
/// `dump`) right now. A thread's own flag (`GC_DROPPING`) is set only while it holds one, and it
/// counts itself here first, so a zero means no thread's flag is set, this one's included: a handle
/// drop then needs no thread-local read. Process-wide, like `GC_EPOCH`: a sweep on another thread
/// only sends drops to the thread-local check, which answers for this thread as before.
static SWEEPING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Returns `true` if it is safe for a type to run [`Finalize::finalize`].
#[must_use]
#[inline]
pub fn finalizer_safe() -> bool {
    GC_DROPPING.with(|dropping| !dropping.get())
}

// HIWAVE PATCH (gc-drop-no-tls): the test counter exists only with debug assertions (the dev and
// test profiles), so release, parity and `--release` example builds (jsbench) do one thread-local
// read per sweep drop, as before, not two. Not a cargo feature: resolver 2 builds examples with
// dev-dependencies, so a feature turned on there would reach jsbench.
#[cfg(debug_assertions)]
thread_local!(static DROP_TLS_CHECKS: Cell<usize> = const { Cell::new(0) });

/// HIWAVE PATCH (gc-drop-no-tls): [`finalizer_safe`] as the `Drop` of a [`Gc`] or an [`Ephemeron`]
/// asks it, once for every handle dropped. One relaxed load while no thread sweeps (`SWEEPING`);
/// the thread-local flag only during a sweep. Reading the flag on every drop was a `tlv_get_addr`
/// call per drop on macOS: 4.6% of the CPU of the seven worst JetStream tests.
#[inline]
pub(crate) fn drop_finalizer_safe() -> bool {
    if SWEEPING.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        return true;
    }
    drop_finalizer_safe_slow()
}

#[cold]
#[inline(never)]
fn drop_finalizer_safe_slow() -> bool {
    #[cfg(debug_assertions)]
    DROP_TLS_CHECKS.with(|n| n.set(n.get() + 1));
    finalizer_safe()
}

/// HIWAVE PATCH (gc-drop-no-tls): how many handle drops on this thread read the thread-local
/// sweep flag. For tests; it counts only with debug assertions (see `DROP_TLS_CHECKS`).
#[cfg(debug_assertions)]
#[doc(hidden)]
#[must_use]
pub fn drop_tls_checks() -> usize {
    DROP_TLS_CHECKS.with(Cell::get)
}

/// The Allocator handles allocation of garbage collected values.
///
/// The allocator can trigger a garbage collection.
#[derive(Debug, Clone, Copy)]
struct Allocator;

impl Allocator {
    /// Allocate a new garbage collected value to the Garbage Collector's heap.
    fn alloc_gc<T: Trace>(value: GcBox<T>) -> NonNull<GcBox<T>> {
        let element_size = size_of_val::<GcBox<T>>(&value);
        BOA_GC.with(|st| {
            let mut gc = st.borrow_mut();

            Self::manage_state(&mut gc);
            // Safety: value cannot be a null pointer, since `Box` cannot return null pointers.
            let ptr = unsafe { NonNull::new_unchecked(Box::into_raw(Box::new(value))) };
            let erased: NonNull<GcBox<NonTraceable>> = ptr.cast();

            gc.strongs.push(erased);
            gc.runtime.bytes_allocated += element_size;
            // HIWAVE PATCH (work counters): two adds beside the one above; no branch.
            gc.runtime.allocations = gc.runtime.allocations.wrapping_add(1);
            gc.runtime.allocated_bytes = gc.runtime.allocated_bytes.wrapping_add(element_size as u64);

            ptr
        })
    }

    fn alloc_ephemeron<K: Trace + ?Sized, V: Trace>(
        value: EphemeronBox<K, V>,
    ) -> NonNull<EphemeronBox<K, V>> {
        let element_size = size_of_val::<EphemeronBox<K, V>>(&value);
        BOA_GC.with(|st| {
            let mut gc = st.borrow_mut();

            Self::manage_state(&mut gc);
            // Safety: value cannot be a null pointer, since `Box` cannot return null pointers.
            let ptr = unsafe { NonNull::new_unchecked(Box::into_raw(Box::new(value))) };
            let erased: NonNull<dyn ErasedEphemeronBox> = ptr;

            gc.weaks.push(erased);
            gc.runtime.bytes_allocated += element_size;
            // HIWAVE PATCH (work counters): two adds beside the one above; no branch.
            gc.runtime.allocations = gc.runtime.allocations.wrapping_add(1);
            gc.runtime.allocated_bytes = gc.runtime.allocated_bytes.wrapping_add(element_size as u64);

            ptr
        })
    }

    fn alloc_weak_map<K: Trace + ?Sized, V: Trace>() -> WeakMap<K, V> {
        let weak_map = WeakMap {
            inner: Gc::new(GcRefCell::new(RawWeakMap::new())),
        };
        let weak = WeakGc::new(&weak_map.inner);

        BOA_GC.with(|st| {
            let mut gc = st.borrow_mut();

            let weak_box = WeakMapBox { map: weak };

            // Safety: value cannot be a null pointer, since `Box` cannot return null pointers.
            let ptr = unsafe { NonNull::new_unchecked(Box::into_raw(Box::new(weak_box))) };
            let erased: ErasedWeakMapBoxPointer = ptr;

            gc.weak_maps.push(erased);

            weak_map
        })
    }

    fn manage_state(gc: &mut BoaGc) {
        if gc.runtime.bytes_allocated > gc.config.threshold {
            Collector::collect(gc);

            // HIWAVE PATCH (gc-threshold-policy): after every collection the threshold is
            // max(floor, live x k): by default k = 1.5, floor 64 MiB (`ThresholdPolicy`). Upstream
            // (kept as `HIWAVE_GC_POLICY=upstream`) only raised it, to live / 0.7, when a
            // collection left more than 70% of it live, so a heap of mostly garbage kept the
            // 1 MiB start and collected over and over (GC-THRESHOLD, see PATCHES.md).
            match threshold_policy() {
                ThresholdPolicy::Upstream => {
                    // Post collection check
                    // If the allocated bytes are still above the threshold, increase the threshold.
                    if gc.runtime.bytes_allocated
                        > gc.config.threshold / 100 * gc.config.used_space_percentage
                    {
                        gc.config.threshold =
                            gc.runtime.bytes_allocated / gc.config.used_space_percentage * 100;
                    }
                }
                ThresholdPolicy::Scaled { k, floor } => {
                    gc.config.threshold = scaled_threshold(gc.runtime.bytes_allocated, k, floor);
                }
            }
        }
    }
}

/// HIWAVE PATCH (gc-threshold-policy): how the threshold is set after a collection.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ThresholdPolicy {
    /// Upstream's: raise it to live / 0.7 when a collection leaves more than 70% of it live.
    Upstream,
    /// max(floor, live x k), recomputed after every collection (it may go down).
    Scaled { k: f64, floor: usize },
}

/// HIWAVE PATCH (gc-threshold-policy): the default: k = 1.5, floor 64 MiB. Chosen on Speedometer
/// 3.1 (legion5, 2026-12-01) as the modest setting: +5% score for +9% longest pause, the same
/// count of pauses over 200 ms, +1% peak RSS. Higher k is faster and pauses longer.
const DEFAULT_POLICY: ThresholdPolicy = ThresholdPolicy::Scaled { k: 1.5, floor: 64 << 20 };

/// HIWAVE PATCH (gc-threshold-policy): the policy, read once per process.
/// `HIWAVE_GC_POLICY=upstream` restores upstream's; `HIWAVE_GC_POLICY=<k>,<floor MiB>` sets
/// another scaled one (for measurement); anything else, or unset, is the default.
fn threshold_policy() -> ThresholdPolicy {
    static POLICY: std::sync::OnceLock<ThresholdPolicy> = std::sync::OnceLock::new();
    *POLICY.get_or_init(|| parse_policy(std::env::var("HIWAVE_GC_POLICY").ok().as_deref()))
}

/// HIWAVE PATCH (gc-threshold-policy): `HIWAVE_GC_POLICY`'s value as a policy.
fn parse_policy(value: Option<&str>) -> ThresholdPolicy {
    match value.map(str::trim) {
        Some("upstream") => ThresholdPolicy::Upstream,
        Some(v) => v
            .split_once(',')
            .and_then(|(k, floor)| {
                let k: f64 = k.trim().parse().ok()?;
                // MiB to bytes, refused (so the default is used) if it would overflow.
                let floor: usize = floor.trim().parse::<usize>().ok()?.checked_mul(1 << 20)?;
                (k >= 1.0 && k.is_finite()).then_some(ThresholdPolicy::Scaled { k, floor })
            })
            .unwrap_or(DEFAULT_POLICY),
        None => DEFAULT_POLICY,
    }
}

/// HIWAVE PATCH (gc-threshold-policy): for tests and measurement: the threshold `policy` (a
/// `HIWAVE_GC_POLICY` value, `None` for unset) sets after a collection that leaves `live` bytes;
/// `None` for upstream's policy, which depends on the previous threshold.
#[doc(hidden)]
#[must_use]
pub fn threshold_for(policy: Option<&str>, live: usize) -> Option<usize> {
    match parse_policy(policy) {
        ThresholdPolicy::Upstream => None,
        ThresholdPolicy::Scaled { k, floor } => Some(scaled_threshold(live, k, floor)),
    }
}

/// HIWAVE PATCH (gc-threshold-policy): max(floor, live x k).
fn scaled_threshold(live: usize, k: f64, floor: usize) -> usize {
    ((live as f64 * k) as usize).max(floor)
}

struct Unreachables {
    strong: Vec<GcErasedPointer>,
    weak: Vec<NonNull<dyn ErasedEphemeronBox>>,
}

/// This collector currently functions in four main phases
///
/// Mark -> Finalize -> Mark -> Sweep
///
/// 1. Mark nodes as reachable.
/// 2. Finalize the unreachable nodes.
/// 3. Mark again because `Finalize::finalize` can potentially resurrect dead nodes.
/// 4. Sweep and drop all dead nodes.
///
/// A better approach in a more concurrent structure may be to reorder.
///
/// Mark -> Sweep -> Finalize
struct Collector;

impl Collector {
    /// Run a collection on the full heap.
    fn collect(gc: &mut BoaGc) {
        gc.runtime.collections += 1;
        // HIWAVE PATCH (gc-epoch): before anything can be freed. A reader compares epochs on the
        // same thread as the collection that could free what it holds, so program order suffices;
        // Relaxed is enough.
        GC_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        Self::trace_non_roots(gc);

        let mut tracer = Tracer::new();

        let unreachables = Self::mark_heap(&mut tracer, &gc.strongs, &gc.weaks, &gc.weak_maps);

        assert!(tracer.is_empty(), "The queue should be empty");

        // Only finalize if there are any unreachable nodes.
        if !unreachables.strong.is_empty() || !unreachables.weak.is_empty() {
            // Finalize all the unreachable nodes.
            // SAFETY: All passed pointers are valid, since we won't deallocate until `Self::sweep`.
            unsafe { Self::finalize(unreachables) };

            // Reuse the tracer's already allocated capacity.
            let _final_unreachables =
                Self::mark_heap(&mut tracer, &gc.strongs, &gc.weaks, &gc.weak_maps);
        }

        // SAFETY: The head of our linked list is always valid per the invariants of our GC.
        unsafe {
            Self::sweep(
                &mut gc.strongs,
                &mut gc.weaks,
                &mut gc.runtime.bytes_allocated,
            );
        }
        // HIWAVE PATCH (work counters): what this collection left alive.
        let survivors = gc.runtime.bytes_allocated as u64;
        gc.runtime.survivor_bytes = gc.runtime.survivor_bytes.wrapping_add(survivors);
        gc.runtime.peak_survivor_bytes = gc.runtime.peak_survivor_bytes.max(survivors);

        // Weak maps have to be cleared after the sweep, since the process dereferences GcBoxes.
        gc.weak_maps.retain(|w| {
            // SAFETY: The caller must ensure the validity of every node of `heap_start`.
            let node_ref = unsafe { w.as_ref() };

            if node_ref.is_live() {
                node_ref.clear_dead_entries();

                true
            } else {
                // SAFETY:
                // The `Allocator` must always ensure its start node is a valid, non-null pointer that
                // was allocated by `Box::from_raw(Box::new(..))`.
                let _unmarked_node = unsafe { Box::from_raw(w.as_ptr()) };

                false
            }
        });

        gc.strongs.shrink_to(gc.strongs.len() >> 2);
        gc.weaks.shrink_to(gc.weaks.len() >> 2);
        gc.weak_maps.shrink_to(gc.weak_maps.len() >> 2);
    }

    fn trace_non_roots(gc: &BoaGc) {
        // Count all the handles located in GC heap.
        // Then, we can find whether there is a reference from other places, and they are the roots.
        for node in &gc.strongs {
            // SAFETY: node must be valid as this phase cannot drop any node.
            let trace_non_roots_fn = unsafe { node.as_ref() }.trace_non_roots_fn();

            // SAFETY: The function pointer is appropriate for this node type because we extract it from it's VTable.
            unsafe {
                trace_non_roots_fn(*node);
            }
        }

        for eph in &gc.weaks {
            // SAFETY: node must be valid as this phase cannot drop any node.
            let eph_ref = unsafe { eph.as_ref() };
            eph_ref.trace_non_roots();
        }
    }

    /// Walk the heap and mark any nodes deemed reachable
    fn mark_heap(
        tracer: &mut Tracer,
        strongs: &[GcErasedPointer],
        weaks: &[EphemeronPointer],
        weak_maps: &[ErasedWeakMapBoxPointer],
    ) -> Unreachables {
        // Walk the list, tracing and marking the nodes
        let mut strong_dead = Vec::new();
        let mut pending_ephemerons = Vec::new();

        // === Preliminary mark phase ===
        //
        // 0. Get the naive list of possibly dead nodes.
        for node in strongs {
            // SAFETY: node must be valid as this phase cannot drop any node.
            let node_ref = unsafe { node.as_ref() };
            if node_ref.is_rooted() {
                tracer.enqueue(*node);

                // SAFETY: all nodes must be valid as this phase cannot drop any node.
                unsafe {
                    tracer.trace_until_empty();
                }
            } else if !node_ref.is_marked() {
                strong_dead.push(*node);
            }
        }

        // 0.1. Early return if there are no ephemerons in the GC
        if weaks.is_empty() {
            strong_dead.retain_mut(|node| {
                // SAFETY: node must be valid as this phase cannot drop any node.
                unsafe { !node.as_ref().is_marked() }
            });
            return Unreachables {
                strong: strong_dead,
                weak: Vec::new(),
            };
        }

        // === Weak mark phase ===
        //
        //
        // 1. Get the naive list of ephemerons that are supposedly dead or their key is dead and
        // trace all the ephemerons that have roots and their keys are live. Also remove from
        // this list the ephemerons that are marked but their value is dead.
        for eph in weaks {
            // SAFETY: node must be valid as this phase cannot drop any node.
            let eph_ref = unsafe { eph.as_ref() };
            let header = eph_ref.header();
            if header.is_rooted() {
                header.mark();
            }
            // SAFETY: the garbage collector ensures `eph_ref` always points to valid data.
            if unsafe { !eph_ref.trace(tracer) } {
                pending_ephemerons.push(*eph);
            }

            // SAFETY: all nodes must be valid as this phase cannot drop any node.
            unsafe {
                tracer.trace_until_empty();
            }
        }

        // 2. Trace all the weak pointers in the live weak maps to make sure they do not get swept.
        for w in weak_maps {
            // SAFETY: node must be valid as this phase cannot drop any node.
            let node_ref = unsafe { w.as_ref() };

            // SAFETY: The garbage collector ensures that all nodes are valid.
            unsafe { node_ref.trace(tracer) };

            // SAFETY: all nodes must be valid as this phase cannot drop any node.
            unsafe {
                tracer.trace_until_empty();
            }
        }

        // 3. Iterate through all pending ephemerons, removing the ones which have been successfully
        // traced. If there are no changes in the pending ephemerons list, it means that there are no
        // more reachable ephemerons from the remaining ephemeron values.
        let mut previous_len = pending_ephemerons.len();
        loop {
            pending_ephemerons.retain_mut(|eph| {
                // SAFETY: node must be valid as this phase cannot drop any node.
                let eph_ref = unsafe { eph.as_ref() };
                // SAFETY: the garbage collector ensures `eph_ref` always points to valid data.
                let is_key_marked = unsafe { !eph_ref.trace(tracer) };

                // SAFETY: all nodes must be valid as this phase cannot drop any node.
                unsafe {
                    tracer.trace_until_empty();
                }

                is_key_marked
            });

            if previous_len == pending_ephemerons.len() {
                break;
            }

            previous_len = pending_ephemerons.len();
        }

        // 4. The remaining list should contain the ephemerons that are either unreachable or its key
        // is dead. Cleanup the strong pointers since this procedure could have marked some more strong
        // pointers.
        strong_dead.retain_mut(|node| {
            // SAFETY: node must be valid as this phase cannot drop any node.
            unsafe { !node.as_ref().is_marked() }
        });

        Unreachables {
            strong: strong_dead,
            weak: pending_ephemerons,
        }
    }

    /// # Safety
    ///
    /// Passing a `strong` or a `weak` vec with invalid pointers will result in Undefined Behaviour.
    unsafe fn finalize(unreachables: Unreachables) {
        for node in unreachables.strong {
            // SAFETY: The caller must ensure all pointers inside `unreachables.strong` are valid.
            let node_ref = unsafe { node.as_ref() };
            let run_finalizer_fn = node_ref.run_finalizer_fn();

            // SAFETY: The function pointer is appropriate for this node type because we extract it from it's VTable.
            unsafe {
                run_finalizer_fn(node);
            }
        }
        for node in unreachables.weak {
            // SAFETY: The caller must ensure all pointers inside `unreachables.weak` are valid.
            let node = unsafe { node.as_ref() };
            node.finalize_and_clear();
        }
    }

    /// # Safety
    ///
    /// - Providing an invalid pointer in the `heap_start` or in any of the headers of each
    ///   node will result in Undefined Behaviour.
    /// - Providing a list of pointers that weren't allocated by `Box::into_raw(Box::new(..))`
    ///   will result in Undefined Behaviour.
    unsafe fn sweep(
        strong: &mut Vec<GcErasedPointer>,
        weak: &mut Vec<EphemeronPointer>,
        total_allocated: &mut usize,
    ) {
        let _guard = DropGuard::new();

        strong.retain(|node| {
            // SAFETY: The caller must ensure the validity of every node of `heap_start`.
            let node_ref = unsafe { node.as_ref() };
            if node_ref.is_marked() {
                node_ref.header.unmark();
                node_ref.reset_non_root_count();

                true
            } else {
                // SAFETY: The algorithm ensures only unmarked/unreachable pointers are dropped.
                // The caller must ensure all pointers were allocated by `Box::into_raw(Box::new(..))`.
                let drop_fn = node_ref.drop_fn();
                let size = node_ref.size();
                *total_allocated -= size;

                // SAFETY: The function pointer is appropriate for this node type because we extract it from it's VTable.
                unsafe {
                    drop_fn(*node);
                }

                false
            }
        });

        weak.retain(|eph| {
            // SAFETY: The caller must ensure the validity of every node of `heap_start`.
            let eph_ref = unsafe { eph.as_ref() };
            let header = eph_ref.header();
            if header.is_marked() {
                header.unmark();
                header.reset_non_root_count();

                true
            } else {
                // SAFETY: The algorithm ensures only unmarked/unreachable pointers are dropped.
                // The caller must ensure all pointers were allocated by `Box::into_raw(Box::new(..))`.
                let unmarked_eph = unsafe { Box::from_raw(eph.as_ptr()) };
                let unallocated_bytes = size_of_val(&*unmarked_eph);
                *total_allocated -= unallocated_bytes;

                false
            }
        });
    }

    // Clean up the heap when BoaGc is dropped
    fn dump(gc: &mut BoaGc) {
        // HIWAVE PATCH (gc-epoch): this frees every node too (the thread's collector is going).
        GC_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Weak maps have to be dropped first, since the process dereferences GcBoxes.
        // This can be done without initializing a dropguard since no GcBox's are being dropped.
        for node in mem::take(&mut gc.weak_maps) {
            // SAFETY:
            // The `Allocator` must always ensure its start node is a valid, non-null pointer that
            // was allocated by `Box::from_raw(Box::new(..))`.
            let _unmarked_node = unsafe { Box::from_raw(node.as_ptr()) };
        }

        // Not initializing a dropguard since this should only be invoked when BOA_GC is being dropped.
        let _guard = DropGuard::new();

        for node in mem::take(&mut gc.strongs) {
            // SAFETY:
            // The `Allocator` must always ensure its start node is a valid, non-null pointer that
            // was allocated by `Box::from_raw(Box::new(..))`.
            let drop_fn = unsafe { node.as_ref() }.drop_fn();

            // SAFETY: The function pointer is appropriate for this node type because we extract it from it's VTable.
            unsafe {
                drop_fn(node);
            }
        }

        for node in mem::take(&mut gc.weaks) {
            // SAFETY:
            // The `Allocator` must always ensure its start node is a valid, non-null pointer that
            // was allocated by `Box::from_raw(Box::new(..))`.
            let _unmarked_node = unsafe { Box::from_raw(node.as_ptr()) };
        }
    }
}

/// HIWAVE PATCH (gc-threshold-policy): this thread's bytes in live `GcBox`es and its current
/// collection threshold (a collection runs when an allocation finds the first above the second).
#[must_use]
pub fn heap_threshold() -> (usize, usize) {
    BOA_GC.with(|gc| {
        let gc = gc.borrow();
        (gc.runtime.bytes_allocated, gc.config.threshold)
    })
}

/// Forcefully runs a garbage collection of all inaccessible nodes.
pub fn force_collect() {
    BOA_GC.with(|current| {
        let mut gc = current.borrow_mut();

        if gc.runtime.bytes_allocated > 0 {
            Collector::collect(&mut gc);
        }
    });
}

#[cfg(test)]
mod test;

/// Returns `true` is any weak maps are currently allocated.
#[cfg(test)]
#[must_use]
pub fn has_weak_maps() -> bool {
    BOA_GC.with(|current| {
        let gc = current.borrow();

        !gc.weak_maps.is_empty()
    })
}
