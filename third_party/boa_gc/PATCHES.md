# Vendored boa_gc 0.22.0, with HiWave's patches

Source: crates.io `boa_gc` 0.22.0 (upstream `boa-dev/boa`, `core/gc`), the version `Cargo.lock`
pins and the vendored Boa depends on. The first commit that added this directory is the crate
exactly as published (byte-identical to the registry's `boa_gc-0.22.0`, plus cargo's `.cargo-ok`
extraction marker, since removed); every change since is
marked `HIWAVE PATCH (...)` and described here. Wired in through `[patch.crates-io]` in the
workspace `Cargo.toml` and excluded from the workspace, like the vendored Boa. Licence as upstream
(Unlicense OR MIT, see `Cargo.toml`).

## Patch: a process-wide collection epoch (`gc-epoch`)

**Why.** IC-MONO-V2: the inline cache's one-compare check for a site's first shape must know the
shape it recorded is still alive without touching it. #1532 held the shape strongly (which kept
dead realms alive); #1544 held it weakly and checked the weak on every hit, a dependent load that
cost the whole gain on the Mac. boa_gc frees nothing outside a collection's sweep (and the
thread's `dump`), so "no collection since I recorded it" is enough. boa_gc already counts
collections, but in its thread-local state: reading that on every hit is a thread-local access, a
function call on macOS.

**What.** `src/lib.rs`: `static GC_EPOCH: AtomicU64`, bumped (Relaxed) at the start of every
`Collector::collect` and in `dump`, read with `pub fn gc_epoch()` (`#[inline]`, a Relaxed load: a
plain load on x86-64 and aarch64). A collection on any thread bumps it, which only makes readers
re-check more often. Marked `HIWAVE PATCH (gc-epoch)`.

**Tests.** `crates/rustkit-js/tests/gc_epoch.rs`: dropping the last handle neither frees the value
nor moves the epoch; `force_collect` advances the epoch and frees it. (boa_gc's own suite needs
dev-dependencies that are not in every seat's offline cache; the rustkit-js test runs everywhere.)

## Patch: the collection threshold follows the live heap (`gc-threshold-policy`)

**Why.** GC-THRESHOLD. Upstream starts the threshold at 1 MiB and, after a collection, raises it
to live / 0.7 only when the collection left more than 70% of it live; it never lowers it. A heap
of mostly short-lived garbage therefore keeps the 1 MiB start and collects again and again, and a
heap that stops leaking (the DOM node table, #1561) keeps a lower threshold than a leaking one and
collects more often late in a long run. On Speedometer 3.1 (legion5, 2026-12-01; develop 20f0d17c,
full suite, 2 rounds interleaved) develop ran 82 collections, most of their time in marking.

**What.** `src/lib.rs`, `Collector::manage_state`: after every collection the threshold is
`max(floor, live x k)`, by default k = 1.5 and floor 64 MiB (`DEFAULT_POLICY`); it may go down.
`HIWAVE_GC_POLICY=upstream` restores upstream's rule (for A/B runs); `HIWAVE_GC_POLICY=<k>,<floor
MiB>` sets another (for measurement); an unusable value is the default. Read once per process.
`heap_threshold()` (live bytes, threshold) and `threshold_for(policy, live)` (doc-hidden) are for
tests. The 1 MiB starting threshold is upstream's, unchanged. Marked
`HIWAVE PATCH (gc-threshold-policy)`.

**Measured** (score / longest pause / pauses over 200 ms / peak RSS, develop; then #1561's diag):
upstream 0.431,0.437 / 342 ms / 13 / 1257 MB; this default 0.459,0.452 / 374 ms / 13 / 1271 MB,
82 -> 28 collections; #1561 0.423,0.414 -> 0.446,0.445. Higher k is faster with longer pauses
(k = 3, floor 64: develop 0.487,0.479, longest pause 579 ms, RSS 1445 MB). The modest k was chosen
because latency comes right after speed in priority (Atlas).

**Tests.** `crates/rustkit-js/tests/gc_threshold_policy.rs`: after several MB of garbage the
threshold is at least the floor (red with upstream's rule: 1024 KiB); the policy's values for
small and large heaps, an override, `upstream`, and unusable values.

## Patch: the collector's work counted for the work-counter gate (`work counters`)

Described with the vendored Boa's patches, in `third_party/boa_engine/patches/work-counters-gc.md`
(P4 part 2): `src/lib.rs` counts allocations and their bytes beside the existing byte count, and
per collection the bytes its sweep left alive; `pub fn work_counts()` reads them. Marked
`HIWAVE PATCH (work counters)`.

## Patch: a handle drop reads no thread-local outside a sweep (`gc-drop-no-tls`)

**Why.** GC-DROP-NO-TLS (S0-4's first target, findings OVERLAP-2026-12). `Drop for Gc<T>` (and
`for Ephemeron`) asked `finalizer_safe()` on every drop: a `thread_local!` read of `GC_DROPPING`,
which on macOS is a call to `tlv_get_addr`. Sampled on the MacBook at develop `a65007144`, that call
under `finalizer_safe` was 4.6% of the CPU on average over the seven worst JetStream tests (zlib 7.3%,
segmentation 6.8%, n-body 6.5%) and 1.3% of the full Speedometer suite.

**What.** `src/lib.rs`: `static SWEEPING: AtomicUsize`, the number of threads holding a
`DropGuard` (in a sweep or a `dump`). `DropGuard::new` counts the thread before it sets its flag;
`Drop` clears the flag and then uncounts it. `drop_finalizer_safe()`, which both `Drop` impls call,
answers `true` after one relaxed load when the count is zero, and otherwise reads the thread-local
flag as before (`#[cold]`). The answer is the same as before for the dropping thread: its own flag is
set only while it is counted, and it sees its own increment. A sweep on another thread only sends
drops down the slow path. `drop_tls_checks()` counts slow-path reads per thread, for tests; it and its thread-local exist only with debug assertions (dev and test profiles), so release, parity and `--release` example builds such as jsbench do no extra read. Not a cargo feature: resolver 2 builds examples with dev-dependencies, so a feature enabled there would reach jsbench. Marked
`HIWAVE PATCH (gc-drop-no-tls)`.

**Tests.** `crates/rustkit-js/tests/gc_drop_tls.rs`: 1000 handle drops outside a collection read the
flag 0 times (1000 before). `crates/rustkit-js/tests/gc_drop_tls_sweep.rs`: a collection's sweep still
reads it, and an unreachable cycle is freed. One test per file, since the count is process-wide.
