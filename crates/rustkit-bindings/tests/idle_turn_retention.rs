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

/// What one window of idle turns left: live bytes the allocator holds, and the part of them the collector counts.
#[derive(Clone, Copy, Debug)]
struct Window {
    grew: isize,
    counted: isize,
}

/// A window leaves "only counted garbage" when what the collector cannot see stays in proportion to what it can: a turn's
/// argument strings, freed with their array (about as much as it counts), and 16 KiB of slack: a quarter of the old test's 64 KiB
/// over 1000 turns, so the same ~65 bytes a turn. A script compiled per call leaves ~10x what it counts, in EVERY window (~10 MB
/// here); a holder of 100 bytes a turn leaves 25,000 a window, over the slack in every one.
///
/// One window may break that without a leak: the collector keeps a `Vec` of every box it manages (`gc.strongs`), and it
/// doubles (~207 KB, once) when the count passes its capacity. The turn it passes it on depends on how many boxes the build
/// makes before the first turn: turn ~1311 on develop, 1256 with the ICU4X Intl, earlier with any change that adds a few
/// dozen. A total over one fixed span failed or passed on where that step fell (#1986, #1971 in batch 240). So the worst
/// window is set aside and every other must be in proportion: a growth that is a rate fails the rest; a single step does not.
/// The slack is per window and quarter-sized, so a rate is no easier to hide than in the old single total.
fn leaves_only_counted_garbage(windows: &[Window]) -> Result<(), String> {
    const SLACK: isize = 16 * 1024;
    if let Some(w) = windows.iter().find(|w| w.counted < 0) {
        return Err(format!("a collection ran mid-test ({w:?}): shorten the run"));
    }
    let mut excess: Vec<(isize, usize)> =
        windows.iter().enumerate().map(|(i, w)| ((w.grew - w.counted) - w.counted - SLACK, i)).collect();
    excess.sort();
    // Set the single worst window aside; the rest must be in proportion.
    let kept = &excess[..excess.len() - 1];
    match kept.iter().rev().find(|(over, _)| *over >= 0) {
        None => Ok(()),
        Some((over, i)) => Err(format!(
            "window {i} left {} live bytes, only {} of them counted by the collector ({over} over its allowance), and it is not the one window set aside: {windows:?}",
            windows[*i].grew, windows[*i].counted
        )),
    }
}

/// The rule itself, on the numbers measured at develop f796aeefa (3,000 turns, 250 a window, 110,000 uncounted a window, one
/// window carrying the doubling) and on a leak.
#[test]
fn one_window_of_table_growth_is_not_a_leak_and_a_rate_is() {
    let steady = Window { grew: 214_000, counted: 104_000 };
    let step = Window { grew: 214_000 + 206_784, counted: 104_000 };
    assert!(leaves_only_counted_garbage(&[steady, steady, step, steady]).is_ok());
    assert!(leaves_only_counted_garbage(&[step, steady, steady, steady]).is_ok());
    assert!(leaves_only_counted_garbage(&[steady, steady, steady, steady]).is_ok());
    // A script compiled per call: ~10x what the collector counts, every window.
    let leak = Window { grew: 10_000_000, counted: 104_000 };
    assert!(leaves_only_counted_garbage(&[leak, leak, leak, leak]).is_err());
    // A rate a tenth of that is still caught; a doubling plus a rate is caught (the step does not hide it).
    let slow = Window { grew: 214_000 + 400_000, counted: 104_000 };
    assert!(leaves_only_counted_garbage(&[slow, slow, step, slow]).is_err());
    assert!(leaves_only_counted_garbage(&[Window { grew: 0, counted: -1 }, steady]).is_err());
    // 100 bytes a turn held outside the collector: +25,000 uncounted in every window. With the one-time doubling in one of them
    // it must still fail (R2 on #1994): the doubling is set aside, the other three keep their 25,000.
    let holder = Window { grew: 214_000 + 25_000, counted: 104_000 };
    assert!(leaves_only_counted_garbage(&[holder, holder, holder, holder]).is_err());
    let holder_step = Window { grew: 214_000 + 25_000 + 206_784, counted: 104_000 };
    assert!(leaves_only_counted_garbage(&[holder, holder_step, holder, holder]).is_err());
    // The natural proportion (6,000 uncounted over what is counted per window) leaves headroom for noise, not for a rate.
    assert!(leaves_only_counted_garbage(&[Window { grew: 214_000 + 8_000, counted: 104_000 }; 4]).is_ok());
}

/// Four windows of 250 idle turns after a warm-up, each turn also holding `held` bytes outside the collector (a real holder: a
/// leaked allocation the collector cannot see). No collection is forced, as none is in the app.
fn idle_windows(held: usize) -> Vec<Window> {
    // BYTES counts every thread's allocations: the two tests that run pages take turns, or one's planted holder is the other's growth.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(
        Document::parse_html("<!DOCTYPE html><html><body></body></html>").unwrap(),
    ))
    .unwrap();
    for k in 0..300 {
        idle_turn(&b, k); // warm up: caches, shapes, interned strings.
    }
    let mut windows = Vec::new();
    for w in 0..4u64 {
        let (bytes, (gc, _)) = (BYTES.load(Ordering::Relaxed), boa_gc::heap_threshold());
        for k in 0..250 {
            idle_turn(&b, 300 + w * 250 + k);
            if held > 0 {
                std::mem::forget(vec![0u8; held].into_boxed_slice());
            }
        }
        let (bytes_after, (gc_after, _)) = (BYTES.load(Ordering::Relaxed), boa_gc::heap_threshold());
        windows.push(Window { grew: bytes_after - bytes, counted: gc_after as isize - gc as isize });
    }
    windows
}

#[test]
fn an_idle_pages_turns_leave_only_garbage_the_collector_counts() {
    let windows = idle_windows(0);
    if let Err(why) = leaves_only_counted_garbage(&windows) {
        panic!("1000 idle turns: {why}");
    }
}

/// The check has teeth: 100 bytes a turn held outside the collector (25,000 a window) is a leak this test must see, though the
/// collector's own list doubling hides in the window set aside.
#[test]
fn a_holder_of_100_bytes_a_turn_outside_the_collector_is_caught() {
    let windows = idle_windows(100);
    assert!(leaves_only_counted_garbage(&windows).is_err(), "100 B/turn held outside the GC passed: {windows:?}");
}
