//! FLIGHT-RECORDER: an in-memory, per-thread event timeline for ordering and timing hunts.
//!
//! The engine's hunts (walmart's ordering, the JetStream WASM harness's hidden stack overflow)
//! each started by writing temporary prints. This crate keeps the prints: [`fr_event!`] at the
//! places where order and timing matter, recorded into a ring per thread, drained into a dump at
//! the end of a run, and `tools/flight/diff.py` names the first event where two runs part.
//!
//! - Compiled out (no `enabled` feature, the shipped app's default): `fr_event!` expands to an
//!   `if false` block whose arguments are type-checked and never evaluated.
//! - Compiled in, switched off (parity-capture's default): one relaxed atomic load per event.
//! - Switched on (`HIWAVE_FLIGHT_RECORDER=1`, or [`set_enabled`]): a fixed-size push into the
//!   thread's ring. No allocation per event, no I/O until [`drain`].
//!
//! An event carries numbers and `&'static str` only: no URLs, hosts or page text (shapes, not
//! content, as for the Inspector event log). To follow one request, carry its id.

#![cfg_attr(not(feature = "enabled"), allow(dead_code))]

/// Whether the recorder is compiled into this build. The shipped app asserts it is not.
pub const COMPILED_IN: bool = cfg!(feature = "enabled");

/// Events a thread keeps; past it the oldest are dropped and counted.
pub const RING_CAPACITY: usize = 64 * 1024;

/// What happened. Append only: the dump names kinds, so renumbering is harmless, but a diff of two
/// builds reads best when the names stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum Kind {
    /// A live turn began (`a`: view, `b`: ms of time it was given; `detail`: "live" or "real").
    TurnStart,
    /// A live turn ended (`a`: view, `b`: microseconds it took).
    TurnEnd,
    /// A timer was set (`a`: timer id, `b`: delay ms).
    TimerScheduled,
    /// A timer's callback ran (`a`: timer id).
    TimerFired,
    /// A fetch or XHR request was started (`a`: request id; `detail`: "fetch" / "xhr" / "beacon").
    RequestStart,
    /// A response arrived (`a`: request id, `b`: status).
    RequestResponse,
    /// A request was aborted or failed (`a`: request id; `detail`: "error", or "script" for a
    /// page's abort).
    RequestEnd,
    /// A relayout began (`a`: view, `b`: how many causes; `detail`: the first cause).
    RelayoutStart,
    /// A relayout ended (`a`: view, `b`: microseconds).
    RelayoutEnd,
    /// A frame was painted (`a`: display-list items).
    Paint,
    /// A view's frame was rendered (`a`: view; `detail`: "failed" when it was not).
    FrameCommit,
    /// A settle step ran (`a`: virtual ms reached).
    SettleStep,
    /// The settle was cut short (`a`: virtual ms reached; `detail`: "fell_back" when it did).
    SettleCut,
    /// A budget stopped a script (`a`: units of JavaScript work run on this thread so far, `b`: the
    /// budget spent in microseconds when it is charged in units of work, else 0; `detail`: which
    /// limit).
    BudgetStop,
    /// A path gave up or swallowed a failure instead of reporting it (`detail`: why).
    GaveUp,
    /// A marker for tests and one-off hunts (`detail`: what).
    Mark,
    /// A script execution was charged to a budget counted in units of work (`a`: the units it was
    /// charged, its JavaScript plus the layouts it forced; `b`: the budget spent after it, in
    /// microseconds). On a fixed replay both are the same every run: the first one that is not is
    /// where two runs' work parts.
    WorkCharged,
}

impl Kind {
    /// Every kind, in declaration order: `ALL[k as usize] == k`. Script-side events name a kind by
    /// its index here (`__rk.fr`).
    pub const ALL: [Kind; 17] = [
        Kind::TurnStart,
        Kind::TurnEnd,
        Kind::TimerScheduled,
        Kind::TimerFired,
        Kind::RequestStart,
        Kind::RequestResponse,
        Kind::RequestEnd,
        Kind::RelayoutStart,
        Kind::RelayoutEnd,
        Kind::Paint,
        Kind::FrameCommit,
        Kind::SettleStep,
        Kind::SettleCut,
        Kind::BudgetStop,
        Kind::GaveUp,
        Kind::Mark,
        Kind::WorkCharged,
    ];

    pub fn from_index(index: u16) -> Option<Kind> {
        Self::ALL.get(index as usize).copied()
    }

    pub const fn name(self) -> &'static str {
        match self {
            Kind::TurnStart => "turn_start",
            Kind::TurnEnd => "turn_end",
            Kind::TimerScheduled => "timer_scheduled",
            Kind::TimerFired => "timer_fired",
            Kind::RequestStart => "request_start",
            Kind::RequestResponse => "request_response",
            Kind::RequestEnd => "request_end",
            Kind::RelayoutStart => "relayout_start",
            Kind::RelayoutEnd => "relayout_end",
            Kind::Paint => "paint",
            Kind::FrameCommit => "frame_commit",
            Kind::SettleStep => "settle_step",
            Kind::SettleCut => "settle_cut",
            Kind::BudgetStop => "budget_stop",
            Kind::GaveUp => "gave_up",
            Kind::Mark => "mark",
            Kind::WorkCharged => "work_charged",
        }
    }
}

/// One recorded event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// Order across all threads.
    pub seq: u64,
    /// Nanoseconds since the recorder first ran in this process. Shown in a diff, never compared.
    pub wall_ns: u64,
    /// The thread's page clock when the event happened, in microseconds (-1: not known).
    pub virtual_us: i64,
    pub kind: Kind,
    pub a: u64,
    pub b: u64,
    pub detail: &'static str,
}

/// Record an event when the recorder is on. See the crate docs.
///
/// `fr_event!(Kind)`, `fr_event!(Kind, a)`, `fr_event!(Kind, a, b)`, `fr_event!(Kind, a, b, "detail")`;
/// `a` and `b` are cast to `u64` with `as`.
#[cfg(feature = "enabled")]
#[macro_export]
macro_rules! fr_event {
    ($kind:ident) => { $crate::fr_event!($kind, 0u64, 0u64, "") };
    ($kind:ident, $a:expr) => { $crate::fr_event!($kind, $a, 0u64, "") };
    ($kind:ident, $a:expr, $b:expr) => { $crate::fr_event!($kind, $a, $b, "") };
    ($kind:ident, $a:expr, $b:expr, $detail:expr) => {
        if $crate::on() {
            $crate::record($crate::Kind::$kind, ($a) as u64, ($b) as u64, $detail);
        }
    };
}

/// Compiled out: type-checked, never evaluated.
#[cfg(not(feature = "enabled"))]
#[macro_export]
macro_rules! fr_event {
    ($kind:ident $(, $arg:expr)* $(,)?) => {
        if false {
            let _ = $crate::Kind::$kind;
            $( let _ = &$arg; )*
        }
    };
}

#[cfg(feature = "enabled")]
mod imp {
    use super::{Event, Kind, RING_CAPACITY};
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;

    /// 0: not read yet, 1: off, 2: on.
    static SWITCH: AtomicU8 = AtomicU8::new(0);
    static SEQ: AtomicU64 = AtomicU64::new(0);
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    static REGISTRY: Mutex<Vec<Arc<Mutex<Ring>>>> = Mutex::new(Vec::new());

    pub(crate) struct Ring {
        pub(crate) thread: String,
        pub(crate) events: Vec<Event>,
        /// Where the next event goes once the ring is full.
        pub(crate) next: usize,
        pub(crate) dropped: u64,
    }

    thread_local! {
        static RING: RefCell<Option<Arc<Mutex<Ring>>>> = const { RefCell::new(None) };
        static VIRTUAL_US: Cell<i64> = const { Cell::new(-1) };
        static THIS_THREAD: Cell<bool> = const { Cell::new(false) };
    }

    pub fn set_enabled_on_this_thread(on: bool) {
        THIS_THREAD.with(|t| t.set(on));
    }

    #[inline]
    pub fn on() -> bool {
        if THIS_THREAD.with(Cell::get) {
            return true;
        }
        match SWITCH.load(Ordering::Relaxed) {
            2 => true,
            1 => false,
            _ => {
                let on = std::env::var_os("HIWAVE_FLIGHT_RECORDER").is_some_and(|v| v == "1");
                // A set_enabled() that raced this read wins.
                let _ = SWITCH.compare_exchange(0, if on { 2 } else { 1 }, Ordering::Relaxed, Ordering::Relaxed);
                SWITCH.load(Ordering::Relaxed) == 2
            }
        }
    }

    pub fn set_enabled(on: bool) {
        SWITCH.store(if on { 2 } else { 1 }, Ordering::Relaxed);
    }

    pub fn set_virtual_ms(ms: f64) {
        VIRTUAL_US.with(|v| v.set(if ms.is_finite() { (ms * 1000.0).round() as i64 } else { -1 }));
    }

    fn ring() -> Arc<Mutex<Ring>> {
        RING.with(|r| {
            r.borrow_mut()
                .get_or_insert_with(|| {
                    let current = std::thread::current();
                    let thread = current.name().map_or_else(|| format!("{:?}", current.id()), str::to_owned);
                    let ring = Arc::new(Mutex::new(Ring { thread, events: Vec::new(), next: 0, dropped: 0 }));
                    REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).push(ring.clone());
                    ring
                })
                .clone()
        })
    }

    pub fn record(kind: Kind, a: u64, b: u64, detail: &'static str) {
        let event = Event {
            seq: SEQ.fetch_add(1, Ordering::Relaxed),
            wall_ns: EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as u64,
            virtual_us: VIRTUAL_US.with(Cell::get),
            kind,
            a,
            b,
            detail,
        };
        let ring = ring();
        let mut ring = ring.lock().unwrap_or_else(|e| e.into_inner());
        if ring.events.len() < RING_CAPACITY {
            ring.events.push(event);
        } else {
            let at = ring.next;
            ring.events[at] = event;
            ring.next = (at + 1) % RING_CAPACITY;
            ring.dropped += 1;
        }
    }

    pub fn drain() -> super::Dump {
        let rings: Vec<_> = REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut dump = super::Dump::default();
        for ring in rings {
            let mut ring = ring.lock().unwrap_or_else(|e| e.into_inner());
            let next = ring.next;
            let mut events = std::mem::take(&mut ring.events);
            events.rotate_left(next);
            ring.next = 0;
            if ring.dropped > 0 {
                dump.dropped.push((ring.thread.clone(), ring.dropped));
                ring.dropped = 0;
            }
            dump.events.extend(events.into_iter().map(|e| (ring.thread.clone(), e)));
        }
        dump.events.sort_by_key(|(_, e)| e.seq);
        dump
    }
}

/// What [`drain`] took: every thread's events in `seq` order, and the threads that dropped some.
#[derive(Clone, Debug, Default)]
pub struct Dump {
    pub events: Vec<(String, Event)>,
    pub dropped: Vec<(String, u64)>,
}

impl Dump {
    /// JSON Lines: one event per line, then one `{"dropped": ...}` line per thread that dropped.
    pub fn to_jsonl(&self) -> String {
        let mut out = String::new();
        for (thread, e) in &self.events {
            out.push_str(&format!(
                "{{\"seq\":{},\"thread\":{},\"wall_ns\":{},\"virtual_us\":{},\"kind\":\"{}\",\"a\":{},\"b\":{},\"detail\":{}}}\n",
                e.seq,
                json_str(thread),
                e.wall_ns,
                e.virtual_us,
                e.kind.name(),
                e.a,
                e.b,
                json_str(e.detail)
            ));
        }
        for (thread, n) in &self.dropped {
            out.push_str(&format!("{{\"dropped\":{},\"thread\":{}}}\n", n, json_str(thread)));
        }
        out
    }

    /// Events by kind name, for a record's summary.
    pub fn counts(&self) -> Vec<(&'static str, u64)> {
        let mut counts: Vec<(&'static str, u64)> = Vec::new();
        for (_, e) in &self.events {
            match counts.iter_mut().find(|(k, _)| *k == e.kind.name()) {
                Some((_, n)) => *n += 1,
                None => counts.push((e.kind.name(), 1)),
            }
        }
        counts
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Whether events are being recorded. Always false when compiled out.
#[inline]
pub fn on() -> bool {
    #[cfg(feature = "enabled")]
    {
        imp::on()
    }
    #[cfg(not(feature = "enabled"))]
    {
        false
    }
}

/// Turn recording on or off, overriding `HIWAVE_FLIGHT_RECORDER` (tests, a one-off hunt).
pub fn set_enabled(on: bool) {
    #[cfg(feature = "enabled")]
    imp::set_enabled(on);
    #[cfg(not(feature = "enabled"))]
    let _ = on;
}

/// Record on the calling thread only, whatever the process-wide switch says: a test in a binary
/// shared with other tests records its own events without switching theirs on.
pub fn set_enabled_on_this_thread(on: bool) {
    #[cfg(feature = "enabled")]
    imp::set_enabled_on_this_thread(on);
    #[cfg(not(feature = "enabled"))]
    let _ = on;
}

/// The calling thread's page clock, which later events on this thread carry.
pub fn set_virtual_ms(ms: f64) {
    #[cfg(feature = "enabled")]
    imp::set_virtual_ms(ms);
    #[cfg(not(feature = "enabled"))]
    let _ = ms;
}

/// Record one event. Use [`fr_event!`], which skips this when the recorder is off.
#[doc(hidden)]
pub fn record(kind: Kind, a: u64, b: u64, detail: &'static str) {
    #[cfg(feature = "enabled")]
    imp::record(kind, a, b, detail);
    #[cfg(not(feature = "enabled"))]
    let _ = (kind, a, b, detail);
}

/// Take every thread's events recorded so far (the rings are left empty).
pub fn drain() -> Dump {
    #[cfg(feature = "enabled")]
    {
        imp::drain()
    }
    #[cfg(not(feature = "enabled"))]
    {
        Dump::default()
    }
}

#[cfg(test)]
mod tests;
