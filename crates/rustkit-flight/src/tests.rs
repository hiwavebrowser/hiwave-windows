use super::*;

/// The rings are process-wide and `drain` takes every thread's: tests that record and drain run
/// one at a time.
#[cfg(feature = "enabled")]
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// This test thread's events.
#[cfg(feature = "enabled")]
fn mine(dump: &Dump) -> Vec<Event> {
    let me = std::thread::current().name().unwrap().to_owned();
    dump.events.iter().filter(|(t, _)| *t == me).map(|(_, e)| *e).collect()
}

#[cfg(feature = "enabled")]
#[test]
fn events_are_kept_in_order_with_their_virtual_time() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_enabled(true);
    set_virtual_ms(12.5);
    fr_event!(TimerScheduled, 7, 100);
    set_virtual_ms(112.5);
    fr_event!(TimerFired, 7);
    fr_event!(GaveUp, 0, 0, "probe");
    let events = mine(&drain());
    let shape: Vec<_> = events.iter().map(|e| (e.kind.name(), e.a, e.b, e.virtual_us, e.detail)).collect();
    assert_eq!(
        shape,
        [("timer_scheduled", 7, 100, 12_500, ""), ("timer_fired", 7, 0, 112_500, ""), ("gave_up", 0, 0, 112_500, "probe")]
    );
    assert!(events.windows(2).all(|w| w[0].seq < w[1].seq && w[0].wall_ns <= w[1].wall_ns));
}

#[cfg(feature = "enabled")]
#[test]
fn a_full_ring_drops_the_oldest_and_counts_them() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_enabled(true);
    for i in 0..(RING_CAPACITY + 5) as u64 {
        fr_event!(Mark, i);
    }
    let dump = drain();
    let events = mine(&dump);
    assert_eq!(events.len(), RING_CAPACITY);
    assert_eq!((events[0].a, events[RING_CAPACITY - 1].a), (5, (RING_CAPACITY + 4) as u64), "oldest first, newest last");
    let me = std::thread::current().name().unwrap().to_owned();
    assert_eq!(dump.dropped.iter().find(|(t, _)| *t == me).map(|(_, n)| *n), Some(5));
}

#[cfg(feature = "enabled")]
#[test]
fn the_dump_is_json_lines_with_escaped_strings() {
    let dump = Dump {
        events: vec![(
            "a \"thread\"".into(),
            Event { seq: 3, wall_ns: 10, virtual_us: -1, kind: Kind::RequestEnd, a: 9, b: 0, detail: "aborted\n" },
        )],
        dropped: vec![("t".into(), 2)],
    };
    assert_eq!(
        dump.to_jsonl(),
        "{\"seq\":3,\"thread\":\"a \\\"thread\\\"\",\"wall_ns\":10,\"virtual_us\":-1,\"kind\":\"request_end\",\"a\":9,\"b\":0,\"detail\":\"aborted\\u000a\"}\n\
         {\"dropped\":2,\"thread\":\"t\"}\n"
    );
    assert_eq!(dump.counts(), [("request_end", 1)]);
}

#[cfg(feature = "enabled")]
#[test]
fn compiled_in_says_so() {
    assert!(COMPILED_IN);
}

/// Compiled out, the arguments are never evaluated and nothing is recorded.
#[cfg(not(feature = "enabled"))]
#[test]
fn compiled_out_evaluates_nothing() {
    fn must_not_run() -> u64 {
        panic!("an argument was evaluated")
    }
    set_enabled(true);
    fr_event!(Mark, must_not_run(), must_not_run(), "never");
    fr_event!(TurnStart);
    assert!(!COMPILED_IN && !on());
    assert!(drain().events.is_empty());
}

#[test]
fn kinds_round_trip_through_their_index() {
    for (i, k) in Kind::ALL.iter().enumerate() {
        assert_eq!(*k as usize, i);
        assert_eq!(Kind::from_index(i as u16), Some(*k));
    }
    assert_eq!(Kind::from_index(Kind::ALL.len() as u16), None);
}

#[cfg(feature = "enabled")]
#[test]
fn a_thread_can_record_while_the_process_switch_is_off() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_enabled(false);
    let other = std::thread::Builder::new()
        .name("flight-other".into())
        .spawn(|| fr_event!(Mark, 1))
        .unwrap();
    other.join().unwrap();
    set_enabled_on_this_thread(true);
    fr_event!(Mark, 2);
    set_enabled_on_this_thread(false);
    let dump = drain();
    assert_eq!(mine(&dump).iter().map(|e| e.a).collect::<Vec<_>>(), [2]);
    assert!(!dump.events.iter().any(|(t, _)| t == "flight-other"), "the other thread recorded");
    set_enabled(true);
}
