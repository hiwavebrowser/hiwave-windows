//! HASHER-SWAP: the hashers layout's hot maps and memo keys use instead of std's SipHash, which
//! was 7.4% of NewsSite-Next's JS-thread time (Aftermath `sample` profile, 2026-12-02).
//!
//! - Engine-made keys (box ids, pointers, enum tags): `FxHashMap`. Fast and unseeded, so only
//!   where a page cannot choose the key.
//! - Keys a page controls (text runs, font families, CSS edge values and box structure folded
//!   into a fingerprint): `SeededMap` / `fingerprint_hasher`, foldhash's fast hasher with a
//!   per-process random seed. A page that could build colliding keys could turn a 16k-entry memo
//!   into a probe chain, or make two different layout inputs share a memo fingerprint (a wrong
//!   memo hit); with an unknown seed it cannot aim.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::LazyLock;

pub use rustc_hash::FxHashMap;

/// A seeded fast hash state: random per process, and per map.
pub type SeededState = foldhash::fast::RandomState;

/// A map whose keys a page controls (see the module docs).
pub type SeededMap<K, V> = HashMap<K, V, SeededState>;

/// A hasher for page-influenced memo fingerprints: one state per process, so a fingerprint is
/// stable for the life of the process (memo keys are never kept across processes).
pub fn fingerprint_hasher() -> impl std::hash::Hasher {
    static STATE: LazyLock<SeededState> = LazyLock::new(SeededState::default);
    STATE.build_hasher()
}
