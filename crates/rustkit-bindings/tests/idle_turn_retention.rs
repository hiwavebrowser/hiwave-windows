//! IDLE-GROWTH: an idle page's live turns must leave nothing the collector cannot count. An idle
//! blank tab grew ~4 MB/s on aftermath. Its symbolized heap named the bindings' per-turn calls into
//! the engine's own scripts: each compiled a fresh script (`Context::eval`), and the parse tree,
//! source and bytecode of each are malloc the collector does not see. Against its 64 MiB floor it
//! let several hundred MB pile up between collections. One idle turn here makes the calls the live
//! pump made on every turn of that profile: timers (a different `delta_ms` each turn), the
//! animation clock, the next timer's delay, the network queue and the selection. No collection is
//! forced, as none is in the app.
//! Garbage the collector counts is bounded by its threshold; what it cannot see must stay in step.

use rustkit_bindings::DomBindings;
use rustkit_dom::Document;
use rustkit_js::JsRuntime;
use std::alloc::{GlobalAlloc, Layout, System};
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};

static BYTES: AtomicIsize = AtomicIsize::new(0);

struct Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        BYTES.fetch_add(l.size() as isize, Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        BYTES.fetch_sub(l.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Counting = Counting;

fn idle_turn(b: &DomBindings, k: u64) {
    b.advance_real_timers_for_frame(16 + k % 997, 64, 8)
        .unwrap();
    let _ = b.animation_clock_ms();
    let _ = b.next_timer_delay();
    let _ = b.take_net_requests();
    let _ = b.unshelve_net_requests();
    let _ = b.take_selection_change();
}

#[test]
fn an_idle_pages_turns_leave_only_garbage_the_collector_counts() {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(
        Document::parse_html("<!DOCTYPE html><html><body></body></html>").unwrap(),
    ))
    .unwrap();
    for k in 0..300 {
        idle_turn(&b, k); // warm up: caches, shapes, interned strings.
    }
    let (bytes, (gc, _)) = (BYTES.load(Ordering::Relaxed), boa_gc::heap_threshold());
    for k in 0..1000 {
        idle_turn(&b, k);
    }
    let (bytes_after, (gc_after, _)) = (BYTES.load(Ordering::Relaxed), boa_gc::heap_threshold());
    let (grew, counted) = (bytes_after - bytes, gc_after as isize - gc as isize);
    assert!(
        counted >= 0,
        "a collection ran mid-test ({gc} -> {gc_after} GC bytes): shorten the run"
    );
    // The collector collects when what it counts passes its threshold, so what it cannot see must
    // stay in proportion: a turn's argument strings, freed with their array (about as much as it
    // counts). A script compiled per call leaves ~10x what it counts: ~40 MB here.
    let uncounted = grew - counted;
    assert!(
        uncounted < counted + 64 * 1024,
        "1000 idle turns left {grew} live bytes, only {counted} of them counted by the collector"
    );
}
