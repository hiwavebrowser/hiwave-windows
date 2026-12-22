//! FLIGHT-RECORDER, end to end: the engine records a page's timers, turns, relayouts and frames,
//! in order, and two runs with a planted ordering change (two timers whose delays swap) differ
//! where the change is. The recorder is switched on for this test's thread only
//! (`set_enabled_on_this_thread`), so the other tests in the binary record nothing.
//!
//! `FLIGHT_WRITE_FIXTURE=1` rewrites tools/flight/fixtures/{a,b}.jsonl, the two dumps
//! `scripts/tests/test_flight_diff.py` runs the diff tool on.

use super::*;
use rustkit_flight::{Dump, Kind};


/// Two timers that each write the page; their delays are swapped between the runs.
fn page(first_ms: u32, second_ms: u32) -> String {
    format!(
        "<!doctype html><body><div id=out>-</div><script>\
         setTimeout(function () {{ document.getElementById('out').textContent += 'one'; }}, {first_ms});\
         setTimeout(function () {{ document.getElementById('out').textContent += 'two'; }}, {second_ms});\
         </script></body>"
    )
}

/// Load `html` into `view`, run 200 ms of live turns, and take what this thread recorded. Both
/// runs use one engine and view: view ids count up per process, and two captures (two processes)
/// both have view 1.
fn run(engine: &mut Engine, view: EngineViewId, html: &str) -> Dump {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rustkit_flight::drain();
    engine.load_html(view, html).expect("load");
    for _ in 0..10 {
        rt.block_on(engine.pump_live(view, 20));
        engine.render_view(view).expect("render");
    }
    let me = std::thread::current().name().unwrap().to_owned();
    let mut dump = rustkit_flight::drain();
    dump.events.retain(|(t, _)| *t == me);
    dump
}

fn timer_order(dump: &Dump) -> Vec<(&'static str, u64)> {
    dump.events
        .iter()
        .filter(|(_, e)| matches!(e.kind, Kind::TimerScheduled | Kind::TimerFired))
        .map(|(_, e)| (e.kind.name(), e.a))
        .collect()
}

#[test]
fn two_runs_record_their_timers_in_order_and_part_where_the_order_was_planted() {
    rustkit_flight::set_enabled_on_this_thread(true);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 }).expect("view");
    let a = run(&mut engine, view, &page(30, 60));
    let b = run(&mut engine, view, &page(60, 30));
    // Each page's events carry its own clock: the second page's first event is not at the first
    // page's last time.
    assert!(b.events.first().is_some_and(|(_, e)| e.virtual_us <= 0), "{:?}", b.events.first());
    // Both runs schedule timer 1 then timer 2; run A fires them 1, 2 and run B 2, 1.
    let (ta, tb) = (timer_order(&a), timer_order(&b));
    assert_eq!(&ta[..2], &[("timer_scheduled", 1), ("timer_scheduled", 2)], "{ta:?}");
    assert_eq!(&ta[2..], &[("timer_fired", 1), ("timer_fired", 2)], "{ta:?}");
    assert_eq!(&tb[2..], &[("timer_fired", 2), ("timer_fired", 1)], "{tb:?}");
    // Fired at the page clock's due time: the virtual time each carries.
    let fired_at = |d: &Dump| -> Vec<i64> {
        d.events.iter().filter(|(_, e)| e.kind == Kind::TimerFired).map(|(_, e)| e.virtual_us).collect()
    };
    assert!(fired_at(&a).windows(2).all(|w| w[0] <= w[1]) && fired_at(&a)[0] >= 30_000, "{:?}", fired_at(&a));
    // The engine's own spans are there, closed: turns, relayouts (with a cause) and frames.
    for kind in [Kind::TurnStart, Kind::TurnEnd, Kind::RelayoutStart, Kind::RelayoutEnd, Kind::FrameCommit] {
        assert!(a.events.iter().any(|(_, e)| e.kind == kind), "no {} in {:?}", kind.name(), a.counts());
    }
    let count = |d: &Dump, k: Kind| d.events.iter().filter(|(_, e)| e.kind == k).count();
    assert_eq!(count(&a, Kind::TurnStart), count(&a, Kind::TurnEnd));
    assert_eq!(count(&a, Kind::RelayoutStart), count(&a, Kind::RelayoutEnd));
    assert!(a.events.iter().any(|(_, e)| e.kind == Kind::RelayoutStart && !e.detail.is_empty()));
    if std::env::var_os("FLIGHT_WRITE_FIXTURE").is_some() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/flight/fixtures");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jsonl"), a.to_jsonl()).unwrap();
        std::fs::write(dir.join("b.jsonl"), b.to_jsonl()).unwrap();
    }
}
