//! GC-THRESHOLD (Atlas): after a collection, boa_gc's threshold is max(64 MiB, live x 1.5).
//!
//! Upstream's policy started at 1 MiB and only ever raised the threshold, to live / 0.7, when a
//! collection left more than 70% of it live. A page that mostly makes garbage therefore kept a
//! threshold near 1 MiB and collected again and again, and a heap that stopped leaking (develop's
//! node table fixed, #1561) collected more often than a leaking one. On Speedometer 3.1 (a Linux lane machine,
//! 2 rounds interleaved), the new policy took develop from 0.431/0.437 to 0.459/0.452, collections
//! 82 -> 28, longest pause 342 -> 374 ms, pauses over 200 ms 13 -> 13, peak RSS +1%.
//!
//! Runs in `cargo test -p rustkit-js` (CI and the batch). The GC state is per thread, so the
//! threshold read in the first test is its own thread's.

use rustkit_js::JsRuntime;

const FLOOR: usize = 64 << 20;

#[test]
fn after_collections_of_garbage_the_threshold_is_at_least_the_floor() {
    // The policy is read from the process environment once: with an override set, this run is
    // measuring something else (Prometheus's nit on #1577).
    if std::env::var_os("HIWAVE_GC_POLICY").is_some() {
        eprintln!("HIWAVE_GC_POLICY is set: skipped (this test checks the default policy)");
        return;
    }
    let mut rt = JsRuntime::new().expect("runtime");
    // Several MB of short-lived garbage: past upstream's 1 MiB start, so collections run.
    rt.evaluate_script("var n = 0; for (var i = 0; i < 200000; i++) { var o = { a: i, b: [i, i, i] }; n += o.b.length; } n")
        .expect("garbage");
    let (live, threshold) = boa_gc::heap_threshold();
    assert!(
        threshold >= FLOOR,
        "threshold {} KiB with {} KiB live: below the 64 MiB floor",
        threshold >> 10,
        live >> 10
    );
}

/// The policy itself: max(floor, live x k), the default k = 1.5 and floor 64 MiB; a
/// `HIWAVE_GC_POLICY=<k>,<floor MiB>` override; `upstream` restores upstream's ratchet; anything
/// unusable is the default.
#[test]
fn the_threshold_is_live_times_k_with_a_floor() {
    let mib = 1usize << 20;
    assert_eq!(
        boa_gc::threshold_for(None, mib),
        Some(FLOOR),
        "a small heap: the floor"
    );
    assert_eq!(
        boa_gc::threshold_for(None, 100 * mib),
        Some(150 * mib),
        "a large heap: live x 1.5"
    );
    assert_eq!(
        boa_gc::threshold_for(Some("2,32"), 10 * mib),
        Some(32 * mib)
    );
    assert_eq!(
        boa_gc::threshold_for(Some("2,32"), 40 * mib),
        Some(80 * mib)
    );
    assert_eq!(boa_gc::threshold_for(Some("upstream"), 40 * mib), None);
    let overflow = format!("2,{}", usize::MAX);
    for unusable in ["", "x", "0.5,64", "2", "2,x", "NaN,64", overflow.as_str()] {
        assert_eq!(
            boa_gc::threshold_for(Some(unusable), 100 * mib),
            Some(150 * mib),
            "{unusable:?}"
        );
    }
}
