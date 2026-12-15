//! PASS-MEMO (TEXT-RELAYOUT): a content-keyed memo that keeps what its owner's last pass used.
//!
//! A relayout lays the whole document out again and builds its display list again. Text that did
//! not change wraps and shapes to the same lines, so its wrap ([`crate::text::TextShaper`]'s
//! `wrap_text_lines`) and its painted line data (`paint_line`) are kept here between passes. The
//! bounded shaped-text memo below them cannot do this for a big page: a pass over more text than
//! its budget laps it (census2x's 2.6M-character text page re-shaped everything on every change,
//! about 18 s each).
//!
//! The rule is per owner (a view, named by the engine): [`PassMemo::begin`] starts the owner's
//! pass; an entry the pass uses (a hit or a new one) is kept for the next pass, and one the pass
//! did not use is dropped at the begin after it. So a page's working set is held however large it
//! is, and nothing outlives the pass after its last use. Owners do not evict each other (an
//! iframe's layout between two of its parent's keeps the parent's entries). An owner not begun
//! for `IDLE_BEGINS` begins of others on its thread is dropped with all it held.
//!
//! Every memo of the process shares one [`Budget`] (every thread, every view, both kinds). Before
//! a new entry is kept, [`Budget::make_room`] drops whole views (all their entries, every kind,
//! on any thread) in the order of their last pass, oldest first, never the views the inserting
//! thread's current passes belong to; past that the entry is not kept. The engine has no
//! foreground/background state, so a view's last pass is the recency signal: a background tab
//! does not lay out or paint, so its views are the oldest. Evictions are counted.
//!
//! The key is the call's whole input, compared in full: a lookup hashes the input, and an entry
//! answers only when every field equals (never the hash alone). With no begin on a thread (tests,
//! tools, shaping outside the engine's passes) everything lands in owner 0's current pass; owner 0
//! is never protected and, never begun, its last pass is the oldest, so it is the first view
//! [`Budget::make_room`] drops: such a thread cannot hold the budget against views that lay out.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

/// Begins of other owners on the same thread after which an owner that has not begun is dropped.
const IDLE_BEGINS: u64 = 4096;

/// The process's text memo budget: bytes held by every memo sharing it, its limit, the pass
/// clock that orders views by their last pass, and every view slot (to drop the oldest).
pub(crate) struct Budget {
    limit: usize,
    bytes: AtomicUsize,
    clock: AtomicU64,
    evictions: AtomicU64,
    slots: Mutex<Vec<Weak<dyn Evict>>>,
}

/// One view's entries of one memo kind, as the budget sees them.
trait Evict: Send + Sync {
    fn view(&self) -> (u64, u64);
    fn last_begin(&self) -> u64;
    /// Drop every entry; the bytes freed.
    fn clear(&self) -> usize;
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Budget {
    pub(crate) const fn new(limit: usize) -> Self {
        Budget {
            limit,
            bytes: AtomicUsize::new(0),
            clock: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            slots: Mutex::new(Vec::new()),
        }
    }

    /// Bytes held by every memo sharing this budget.
    pub(crate) fn bytes(&self) -> usize {
        self.bytes.load(Relaxed)
    }

    /// Views dropped whole to make room so far.
    pub(crate) fn evictions(&self) -> u64 {
        self.evictions.load(Relaxed)
    }

    fn fits(&self, bytes: usize) -> bool {
        self.bytes.load(Relaxed) + bytes <= self.limit
    }

    fn register(&self, slot: Weak<dyn Evict>) {
        let mut slots = lock(&self.slots);
        slots.retain(|w| w.strong_count() > 0);
        slots.push(slot);
    }

    /// Room for `bytes` more: drop whole views (every kind, any thread), the one whose last pass
    /// began longest ago first, never a view in `protect`, until it fits. Whether it fits.
    pub(crate) fn make_room(&self, bytes: usize, protect: &[(u64, u64)]) -> bool {
        if self.fits(bytes) {
            return true;
        }
        let live: Vec<Arc<dyn Evict>> = {
            let mut slots = lock(&self.slots);
            slots.retain(|w| w.strong_count() > 0);
            slots.iter().filter_map(Weak::upgrade).collect()
        };
        let mut last: HashMap<(u64, u64), u64> = HashMap::new();
        for s in &live {
            if !protect.contains(&s.view()) {
                let t = last.entry(s.view()).or_insert(0);
                *t = (*t).max(s.last_begin());
            }
        }
        let mut order: Vec<((u64, u64), u64)> = last.into_iter().collect();
        order.sort_by_key(|&(view, t)| (t, view));
        for (view, _) in order {
            if self.fits(bytes) {
                break;
            }
            let freed: usize = live
                .iter()
                .filter(|s| s.view() == view)
                .map(|s| s.clear())
                .sum();
            if freed > 0 {
                self.evictions.fetch_add(1, Relaxed);
            }
        }
        self.fits(bytes)
    }
}

struct Entry<K, V> {
    key: K,
    value: V,
    bytes: usize,
}

struct Passes<K, V> {
    cur: HashMap<u64, Vec<Entry<K, V>>>,
    prev: HashMap<u64, Vec<Entry<K, V>>>,
    cur_bytes: usize,
    prev_bytes: usize,
    /// The thread's begin count at this owner's last begin (for `IDLE_BEGINS`).
    last_local: u64,
}

/// One view's entries of one memo: its two passes, behind a lock only another thread's
/// [`Budget::make_room`] contends for.
struct Slot<K, V> {
    view: (u64, u64),
    last_begin: AtomicU64,
    budget: &'static Budget,
    passes: Mutex<Passes<K, V>>,
}

impl<K: Send, V: Send> Evict for Slot<K, V> {
    fn view(&self) -> (u64, u64) {
        self.view
    }
    fn last_begin(&self) -> u64 {
        self.last_begin.load(Relaxed)
    }
    fn clear(&self) -> usize {
        let mut p = lock(&self.passes);
        let freed = p.cur_bytes + p.prev_bytes;
        p.cur.clear();
        p.prev.clear();
        p.cur_bytes = 0;
        p.prev_bytes = 0;
        self.budget.bytes.fetch_sub(freed, Relaxed);
        freed
    }
}

impl<K, V> Drop for Slot<K, V> {
    fn drop(&mut self) {
        let p = self.passes.get_mut().unwrap_or_else(|e| e.into_inner());
        self.budget
            .bytes
            .fetch_sub(p.cur_bytes + p.prev_bytes, Relaxed);
    }
}

static NEXT_THREAD: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static THREAD: u64 = NEXT_THREAD.fetch_add(1, Relaxed);
}

/// A memo of one kind on one thread: its views' slots.
pub(crate) struct PassMemo<K, V> {
    owners: HashMap<u64, Arc<Slot<K, V>>>,
    current: u64,
    begins: u64,
    budget: &'static Budget,
    hits: u64,
    misses: u64,
}

impl<K: Send + 'static, V: Clone + Send + 'static> PassMemo<K, V> {
    pub(crate) fn new(budget: &'static Budget) -> Self {
        PassMemo {
            owners: HashMap::new(),
            current: 0,
            begins: 0,
            budget,
            hits: 0,
            misses: 0,
        }
    }

    fn slot(&mut self, owner: u64) -> Arc<Slot<K, V>> {
        let budget = self.budget;
        Arc::clone(self.owners.entry(owner).or_insert_with(|| {
            let slot = Arc::new(Slot {
                view: (THREAD.with(|t| *t), owner),
                last_begin: AtomicU64::new(0),
                budget,
                passes: Mutex::new(Passes {
                    cur: HashMap::new(),
                    prev: HashMap::new(),
                    cur_bytes: 0,
                    prev_bytes: 0,
                    last_local: 0,
                }),
            });
            let weak: Weak<dyn Evict> = Arc::downgrade(&slot) as Weak<dyn Evict>;
            budget.register(weak);
            slot
        }))
    }

    /// The view this memo's current pass belongs to (thread, owner): what `make_room` must not
    /// drop. None before this thread's first begin: what it holds then (owner 0) is not protected.
    pub(crate) fn current_view(&self) -> Option<(u64, u64)> {
        (self.begins > 0).then(|| (THREAD.with(|t| *t), self.current))
    }

    /// `owner`'s next pass starts: what its last pass used is kept, what the one before used and
    /// the last did not is dropped.
    pub(crate) fn begin(&mut self, owner: u64) {
        self.begins += 1;
        self.current = owner;
        let begins = self.begins;
        let slot = self.slot(owner);
        slot.last_begin
            .store(self.budget.clock.fetch_add(1, Relaxed) + 1, Relaxed);
        {
            let mut p = lock(&slot.passes);
            self.budget.bytes.fetch_sub(p.prev_bytes, Relaxed);
            p.prev = std::mem::take(&mut p.cur);
            p.prev_bytes = std::mem::replace(&mut p.cur_bytes, 0);
            p.last_local = begins;
        }
        if self.owners.len() > 1 {
            // Dropping a slot gives its bytes back (`Slot::drop`).
            self.owners
                .retain(|&o, s| o == owner || begins - lock(&s.passes).last_local <= IDLE_BEGINS);
        }
    }

    /// The value kept for the input hashed to `hash` whose key `matches`, if any; a hit from the
    /// last pass is carried into this one.
    pub(crate) fn get(&mut self, hash: u64, matches: impl Fn(&K) -> bool) -> Option<V> {
        let slot = self.slot(self.current);
        let mut guard = lock(&slot.passes);
        let p = &mut *guard;
        if let Some(e) = p
            .cur
            .get(&hash)
            .and_then(|b| b.iter().find(|e| matches(&e.key)))
        {
            self.hits += 1;
            return Some(e.value.clone());
        }
        if let Some(bucket) = p.prev.get_mut(&hash) {
            if let Some(i) = bucket.iter().position(|e| matches(&e.key)) {
                let e = bucket.swap_remove(i);
                if bucket.is_empty() {
                    p.prev.remove(&hash);
                }
                p.prev_bytes -= e.bytes;
                p.cur_bytes += e.bytes;
                let value = e.value.clone();
                p.cur.entry(hash).or_default().push(e);
                self.hits += 1;
                return Some(value);
            }
        }
        self.misses += 1;
        None
    }

    /// Keep `value` for `key` in this pass, unless it does not fit the budget (the caller makes
    /// room first with [`Budget::make_room`]). Whether it was kept.
    pub(crate) fn insert(&mut self, hash: u64, key: K, value: V, bytes: usize) -> bool {
        if !self.budget.fits(bytes) {
            return false;
        }
        let slot = self.slot(self.current);
        let mut p = lock(&slot.passes);
        p.cur_bytes += bytes;
        self.budget.bytes.fetch_add(bytes, Relaxed);
        p.cur
            .entry(hash)
            .or_default()
            .push(Entry { key, value, bytes });
        true
    }

    /// Hits and misses since the thread started.
    pub(crate) fn counts(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    /// Bytes this memo holds on this thread, every owner.
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.owners
            .values()
            .map(|s| {
                let p = lock(&s.passes);
                p.cur_bytes + p.prev_bytes
            })
            .sum()
    }

    /// Change every kept value (tests: a wrong entry for verify mode to catch).
    #[cfg(test)]
    pub(crate) fn for_each_value_mut(&mut self, mut f: impl FnMut(&mut V)) {
        for s in self.owners.values() {
            let mut p = lock(&s.passes);
            let p = &mut *p;
            for e in p.cur.values_mut().chain(p.prev.values_mut()).flatten() {
                f(&mut e.value);
            }
        }
    }

    /// Forget everything (tests).
    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.owners.clear();
    }
}

#[cfg(test)]
mod tests {
    //! The process budget (run by `cargo test -p rustkit-layout`, CI's f1 test job). Each test has
    //! its own budget, so tests running in parallel do not share bytes.
    use super::*;

    fn budget(limit: usize) -> &'static Budget {
        Box::leak(Box::new(Budget::new(limit)))
    }

    fn put(
        m: &mut PassMemo<u64, u64>,
        b: &Budget,
        key: u64,
        bytes: usize,
        protect: &[(u64, u64)],
    ) -> bool {
        b.make_room(bytes, protect);
        m.insert(key, key, key, bytes)
    }

    fn has(m: &mut PassMemo<u64, u64>, key: u64) -> bool {
        m.get(key, |k| *k == key).is_some()
    }

    #[test]
    fn over_budget_the_view_with_the_oldest_pass_is_dropped_whole_from_every_memo() {
        let b = budget(1000);
        // Two memo kinds (as the wrap and line-run memos), three views laid out in turn.
        let mut wrap: PassMemo<u64, u64> = PassMemo::new(b);
        let mut line: PassMemo<u64, u64> = PassMemo::new(b);
        for view in 1..=3u64 {
            wrap.begin(view);
            line.begin(view);
            let protect: Vec<_> = [wrap.current_view(), line.current_view()]
                .into_iter()
                .flatten()
                .collect();
            assert!(put(&mut wrap, b, view * 10, 200, &protect));
            assert!(put(&mut line, b, view * 10 + 1, 100, &protect));
        }
        assert_eq!((b.bytes(), b.evictions()), (900, 0));
        // View 4 needs 300 more: view 1 (the oldest pass) goes, both kinds; 2 and 3 stay.
        wrap.begin(4);
        line.begin(4);
        let protect: Vec<_> = [wrap.current_view(), line.current_view()]
            .into_iter()
            .flatten()
            .collect();
        assert!(put(&mut wrap, b, 40, 300, &protect));
        assert_eq!(b.evictions(), 1, "one view dropped");
        assert_eq!(b.bytes(), 900);
        wrap.begin(1);
        line.begin(1);
        assert!(
            !has(&mut wrap, 10) && !has(&mut line, 11),
            "view 1 was dropped whole"
        );
        wrap.begin(3);
        line.begin(3);
        assert!(has(&mut wrap, 30) && has(&mut line, 31), "view 3 kept");
    }

    #[test]
    fn the_current_pass_is_never_dropped_to_make_room() {
        let b = budget(1000);
        let mut wrap: PassMemo<u64, u64> = PassMemo::new(b);
        let mut line: PassMemo<u64, u64> = PassMemo::new(b);
        wrap.begin(1);
        line.begin(2);
        let protect: Vec<_> = [wrap.current_view(), line.current_view()]
            .into_iter()
            .flatten()
            .collect();
        assert!(put(&mut wrap, b, 1, 600, &protect));
        assert!(put(&mut line, b, 2, 300, &protect));
        // The layout pass of view 1 and the paint pass of view 2 are both current: neither is
        // dropped, and the entry that does not fit is not kept.
        assert!(!put(&mut wrap, b, 3, 200, &protect));
        assert_eq!(b.evictions(), 0);
        assert!(has(&mut wrap, 1) && has(&mut line, 2));
        assert_eq!(b.bytes(), 900);
    }

    #[test]
    fn a_thread_that_never_begins_a_pass_is_dropped_first_and_cannot_hold_the_budget() {
        let b = budget(1000);
        // Shaping outside any pass (no begin on its thread): owner 0, unprotected.
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let loose = std::thread::spawn(move || {
            let mut m: PassMemo<u64, u64> = PassMemo::new(b);
            assert_eq!(m.current_view(), None, "no pass, nothing protected");
            let mut kept = 0;
            for k in 0..10u64 {
                // Its own inserts may drop its own owner-0 entries; it never exceeds the budget.
                if put(&mut m, b, k, 150, &[]) {
                    kept += 1;
                }
                assert!(b.bytes() <= 1000);
            }
            held_tx.send(kept).unwrap();
            go_rx.recv().unwrap();
            has(&mut m, 9)
        });
        let kept = held_rx.recv().unwrap();
        assert!(kept >= 6, "it does keep entries ({kept})");
        // A view that lays out, and an older background view: the loose thread goes first.
        let mut bg: PassMemo<u64, u64> = PassMemo::new(b);
        bg.begin(5);
        let mut active: PassMemo<u64, u64> = PassMemo::new(b);
        active.begin(1);
        let before = b.evictions();
        let protect: Vec<_> = active.current_view().into_iter().collect();
        assert!(put(&mut active, b, 1, 600, &protect));
        assert!(b.evictions() > before);
        go_tx.send(()).unwrap();
        assert!(
            !loose.join().unwrap(),
            "the owner-0 entries were dropped first"
        );
    }

    #[test]
    fn another_threads_view_is_dropped_for_this_ones_and_its_bytes_come_back() {
        let b = budget(1000);
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        // A background tab: a view on its own thread, laid out once, then idle.
        let tab = std::thread::spawn(move || {
            let mut m: PassMemo<u64, u64> = PassMemo::new(b);
            m.begin(1);
            let protect: Vec<_> = m.current_view().into_iter().collect();
            assert!(put(&mut m, b, 7, 800, &protect));
            held_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            has(&mut m, 7)
        });
        held_rx.recv().unwrap();
        assert_eq!(b.bytes(), 800);
        // The active tab's view (same owner number, another thread) needs 500.
        let mut m: PassMemo<u64, u64> = PassMemo::new(b);
        m.begin(1);
        let protect: Vec<_> = m.current_view().into_iter().collect();
        assert!(put(&mut m, b, 9, 500, &protect));
        assert_eq!((b.evictions(), b.bytes()), (1, 500));
        go_tx.send(()).unwrap();
        assert!(
            !tab.join().unwrap(),
            "the background tab's entries were dropped"
        );
        // A memo dropped with its thread gives its bytes back.
        drop(m);
        assert_eq!(b.bytes(), 0);
    }
}
