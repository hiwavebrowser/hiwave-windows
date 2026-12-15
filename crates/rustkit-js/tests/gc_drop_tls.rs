//! HIWAVE PATCH (gc-drop-no-tls) in the vendored boa_gc. Every `Gc` (and `Ephemeron`) drop asked
//! whether this thread was sweeping by reading a thread-local flag: on macOS a call to
//! `tlv_get_addr` per drop, 4.6% of the CPU of the seven worst JetStream tests and 1.3% of
//! Speedometer (findings OVERLAP-2026-12, S0-4's first target). A drop now reads the thread-local
//! only while some thread is sweeping. One test per file: the check is process-wide, so another
//! test's collection on a parallel thread would send these drops down the slow path. Runs in
//! rustkit-js's integration tests (gate stage 1); boa_gc's own suite needs dev-dependencies not in
//! every seat's offline cache.
//! `boa_gc::drop_tls_checks()` exists only with debug assertions (the dev/test profile `cargo test`
//! and the gate use), so a `--release` example such as jsbench pays nothing for it.
//! Compiled only with debug assertions, where the counter exists: `cargo test --release` or
//! `--profile parity` skips this file instead of failing to build it.
#![cfg(debug_assertions)]

use boa_gc::Gc;

/// Outside a collection, dropping handles reads no thread-local.
#[test]
fn dropping_handles_outside_a_collection_reads_no_thread_local() {
    let value = Gc::new(7u32);
    let before = boa_gc::drop_tls_checks();
    for _ in 0..1000 {
        let copy = value.clone();
        drop(copy);
    }
    assert_eq!(boa_gc::drop_tls_checks() - before, 0, "1000 handle drops read the sweep flag");
    assert_eq!(*value, 7);
}
