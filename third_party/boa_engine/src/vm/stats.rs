//! HIWAVE PATCH (vm-stats). Diagnostic counters for the interpreter, off unless the environment
//! has `RUSTKIT_VM_STATS=1` (read once per process). When on, the run loop counts every opcode it
//! executes, and the property opcodes count their inline-cache MISSES by site, receiver kind and
//! property name; hits are the opcode count minus the misses. When off, the run loop is the
//! unchanged one (`run_impl::<false>` compiles the counting out) and the miss hooks are a single
//! branch on a path that is already the slow one.
//!
//! `report()` returns the text; with `RUSTKIT_VM_STATS_FILE=<path>` the report is also rewritten to
//! `<path>.t<thread number>` every 1M opcodes and when the thread ends, so a probe that exits without calling
//! `report()` still leaves one.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// HIWAVE PATCH (regex-literal-cache): how many times a regular expression pattern was compiled to
/// a matcher in this process. Always counted (one relaxed increment next to a pattern compile).
static REGEXP_COMPILES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_regexp_compile() {
    REGEXP_COMPILES.fetch_add(1, Ordering::Relaxed);
}

/// The number of regular expression pattern compiles so far in this process. Diagnostic and tests.
#[must_use]
pub fn regexp_compiles() -> u64 {
    REGEXP_COMPILES.load(Ordering::Relaxed)
}

/// HIWAVE PATCH (ic-mono): inline-cache lookups that walked a site's entry list, counted while the
/// counters are on (RUSTKIT_VM_STATS=1). A monomorphic hit takes the site's one-compare check and is
/// not counted.
static IC_LIST_LOOKUPS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn count_ic_list_lookup() {
    if enabled() {
        IC_LIST_LOOKUPS.fetch_add(1, Ordering::Relaxed);
    }
}

/// HIWAVE PATCH (ic-mono-epoch): how many times a monomorphic hit checked its shape's weak reference
/// (counters on). With the GC epoch a hit checks it only after a collection. Tests.
static IC_MONO_WEAK_CHECKS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn count_ic_mono_weak_check() {
    if enabled() {
        IC_MONO_WEAK_CHECKS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Monomorphic hits that checked their shape's weak reference so far in this process. Tests.
#[must_use]
pub fn ic_mono_weak_checks() -> u64 {
    IC_MONO_WEAK_CHECKS.load(Ordering::Relaxed)
}

/// Inline-cache lookups that walked an entry list so far in this process (counters on). Tests.
#[must_use]
pub fn ic_list_lookups() -> u64 {
    IC_LIST_LOOKUPS.load(Ordering::Relaxed)
}

/// HIWAVE PATCH (ic-proto-chain): `GetPropertyByName` inline-cache misses (the full [[Get]] walk)
/// so far in this process, counted while the counters are on. Tests.
static GET_BY_NAME_MISSES: AtomicU64 = AtomicU64::new(0);

/// `GetPropertyByName` misses so far in this process (counters on). Tests.
#[must_use]
pub fn get_by_name_misses() -> u64 {
    GET_BY_NAME_MISSES.load(Ordering::Relaxed)
}

// HIWAVE PATCH (ic-hit-handle): `GetPropertyByName` reads that cloned the receiver's register (a
// reference-count increment and decrement on the object) before looking at the cache.
static GET_BY_NAME_HANDLE_CLONES: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn count_get_by_name_handle_clone() {
    if enabled() {
        GET_BY_NAME_HANDLE_CLONES.fetch_add(1, Ordering::Relaxed);
    }
}

/// `GetPropertyByName` reads that cloned the receiver's register so far in this process (counters
/// on). Tests.
#[must_use]
pub fn get_by_name_handle_clones() -> u64 {
    GET_BY_NAME_HANDLE_CLONES.load(Ordering::Relaxed)
}

// HIWAVE PATCH (work count): units of JavaScript work this thread has run, one per function call
// (ordinary and native) and one per loop back-edge, the two places `check_interrupt` runs. Always
// counted: one thread-local increment next to the interrupt check. The same script on the same
// input counts the same units however fast the machine runs it, so a capture can charge its script
// budget in units instead of wall-clock time (CAPTURE-SCRIPT-BUDGET).
//
// WORK-COUNT: the count is the thread's, but each `Vm` holds its own handle to it (`work_counter`,
// taken when the `Vm` is made; a `Context` never leaves its thread), so counting is a field
// increment. A thread-local access on every call and back-edge is a function call on macOS.
thread_local! {
    static WORK_UNITS: std::rc::Rc<std::cell::Cell<u64>> = std::rc::Rc::new(std::cell::Cell::new(0));
}

/// This thread's work counter, for a `Vm` to hold and count into.
pub(crate) fn work_counter() -> std::rc::Rc<std::cell::Cell<u64>> {
    WORK_UNITS.with(std::rc::Rc::clone)
}

/// Units of JavaScript work run on this thread so far (wrapping): a caller takes the difference of
/// two readings.
#[must_use]
pub fn work_units() -> u64 {
    WORK_UNITS.with(|units| units.get())
}

/// HIWAVE PATCH (regex-exec-result): in this process, the objects `RegExpBuiltinExec` allocated
/// for its results (the match array, index pairs, the indices array) and the properties it defined
/// on the match and indices arrays one at a time (each a full `[[DefineOwnProperty]]`). Always
/// counted, as `REGEXP_COMPILES` is: two relaxed atomic adds, no thread-local (a thread-local read is
/// a call on macOS). Read by tests.
static REGEXP_EXEC_ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static REGEXP_EXEC_DEFINES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_regexp_exec_result(allocations: u64, defines: u64) {
    REGEXP_EXEC_ALLOCATIONS.fetch_add(allocations, Ordering::Relaxed);
    if defines != 0 {
        REGEXP_EXEC_DEFINES.fetch_add(defines, Ordering::Relaxed);
    }
}

/// `(allocations, one-at-a-time property definitions)` made by `RegExpBuiltinExec` for its result
/// objects in this process so far (see `count_regexp_exec_result`). Diagnostic and tests.
#[must_use]
pub fn regexp_exec_result_counts() -> (u64, u64) {
    (REGEXP_EXEC_ALLOCATIONS.load(Ordering::Relaxed), REGEXP_EXEC_DEFINES.load(Ordering::Relaxed))
}

/// Whether the counters are on in this process.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSTKIT_VM_STATS").is_some_and(|v| !v.is_empty() && v != "0"))
}

/// HIWAVE PATCH (work counters, P4): whether the run loop counts the opcodes it runs. On with the
/// vm-stats counters, or alone with `RUSTKIT_WORK_COUNTERS=1` (read once per process): then the
/// opcodes are counted, and nothing else of vm-stats is (no inline-cache misses, no report, no file).
pub(crate) fn counting() -> bool {
    // One cached read, as `enabled()` is: `Context::run` asks on every entry.
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        enabled() || std::env::var_os("RUSTKIT_WORK_COUNTERS").is_some_and(|v| !v.is_empty() && v != "0")
    })
}

/// HIWAVE PATCH (work counters, P4): the opcodes this thread has run, wrapping; `None` when the
/// run loop does not count (`counting`). The same script on the same input runs the same opcodes on
/// any machine, so a gate can compare work instead of wall-clock time. Only `Context::run`'s loop
/// counts: `Context::run_async_with_budget` has a loop of its own that does not (nothing in RustKit
/// calls it today; an async entry would leave its opcodes out of this count).
#[must_use]
pub fn opcodes_run() -> Option<u64> {
    if !counting() {
        return None;
    }
    Some(STATS.with(|s| s.borrow().total))
}

/// Where an inline-cache miss happened.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Site {
    GetByName,
    SetByName,
    GetGlobal,
}

impl Site {
    fn name(self) -> &'static str {
        match self {
            Self::GetByName => "GetPropertyByName",
            Self::SetByName => "SetPropertyByName",
            Self::GetGlobal => "GetNameGlobal",
        }
    }
}

const FLUSH_EVERY: u64 = 1 << 20;
const MAX_NAMES: usize = 4096;

struct Stats {
    ops: [u64; 256],
    total: u64,
    /// (site, cacheable after the miss) -> count.
    misses: HashMap<(Site, bool), u64>,
    /// (site, receiver kind, name) -> count, capped at `MAX_NAMES` distinct keys.
    names: HashMap<(Site, &'static str, String), u64>,
}

impl Default for Stats {
    fn default() -> Self {
        Self { ops: [0; 256], total: 0, misses: HashMap::new(), names: HashMap::new() }
    }
}

impl Drop for Stats {
    fn drop(&mut self) {
        if self.total > 0 && enabled() {
            write_file(&render(self));
        }
    }
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

/// One opcode executed (the counting run loop calls this before each instruction).
#[inline]
pub(crate) fn op(byte: u8) {
    STATS.with(|s| {
        let mut s = s.borrow_mut();
        s.ops[byte as usize] += 1;
        s.total = s.total.wrapping_add(1);
        if enabled() && s.total % FLUSH_EVERY == 0 {
            write_file(&render(&s));
        }
    });
}

/// An inline-cache miss: `receiver` is the kind of value the access was made on, `cacheable` whether
/// the lookup could be cached afterwards (false: the property is not cacheable at all, so every
/// execution will miss).
pub(crate) fn miss(site: Site, name: &str, receiver: &'static str, cacheable: bool) {
    if !enabled() {
        return;
    }
    if site == Site::GetByName {
        GET_BY_NAME_MISSES.fetch_add(1, Ordering::Relaxed);
    }
    let name = shape_of(name);
    let name = name.as_str();
    STATS.with(|s| {
        let mut s = s.borrow_mut();
        *s.misses.entry((site, cacheable)).or_insert(0) += 1;
        if s.names.len() < MAX_NAMES || s.names.contains_key(&(site, receiver, name.to_string())) {
            *s.names.entry((site, receiver, name.to_string())).or_insert(0) += 1;
        }
    });
}

/// Privacy: logs and reports carry shapes, not data. A property name is recorded only when it is an
/// identifier of reasonable length, which is what a name written in the page's script source is;
/// anything else (a string-literal key such as an email or a token, an over-long name) is counted
/// under one bucket. Computed keys (`o[x]`) never reach this: the miss hooks are on the by-name
/// opcodes only.
const OTHER_NAME: &str = "(not an identifier, or longer than 48)";

fn shape_of(name: &str) -> String {
    let mut chars = name.chars();
    let ok = name.len() <= 48
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ok { name.to_string() } else { OTHER_NAME.to_string() }
}

/// The kind of value an access is made on, for the miss report.
pub(crate) fn receiver_kind(value: &crate::JsValue) -> &'static str {
    if value.is_string() {
        "string"
    } else if value.is_number() {
        "number"
    } else if let Some(object) = value.as_object() {
        if object.is_array() {
            "array"
        } else if object.is_callable() {
            "function"
        } else {
            "object"
        }
    } else {
        "other"
    }
}

/// One file per thread (`<path>.t<N>`), so two threads' reports do not overwrite each other.
fn write_file(text: &str) {
    if let Some(path) = std::env::var_os("RUSTKIT_VM_STATS_FILE") {
        let id = format!("{:?}", std::thread::current().id());
        let digits: String = id.chars().filter(char::is_ascii_digit).collect();
        let mut path = path;
        path.push(format!(".t{digits}"));
        drop(std::fs::write(path, text));
    }
}

fn render(s: &Stats) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "vm stats: {} opcodes executed", s.total);
    let mut ops: Vec<(u8, u64)> = s.ops.iter().enumerate().filter(|(_, n)| **n > 0).map(|(i, n)| (i as u8, *n)).collect();
    ops.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let _ = writeln!(out, "opcodes (top 40):");
    for (byte, n) in ops.iter().take(40) {
        let name = crate::vm::opcode::Opcode::decode(*byte).as_str();
        let _ = writeln!(out, "  {name:<28} {n:>12} {:>6.2}%", *n as f64 * 100.0 / s.total.max(1) as f64);
    }
    let _ = writeln!(out, "ic misses (an access that missed its inline cache; hits = executions - misses):");
    let mut sites: Vec<(&(Site, bool), &u64)> = s.misses.iter().collect();
    sites.sort();
    for ((site, cacheable), n) in sites {
        let _ = writeln!(
            out,
            "  {:<20} {:>10} {}",
            site.name(),
            n,
            if *cacheable { "(cacheable: cold, or the shape changed)" } else { "(not cacheable: misses every time)" }
        );
    }
    let mut names: Vec<(&(Site, &'static str, String), &u64)> = s.names.iter().collect();
    names.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let _ = writeln!(out, "ic misses by site, receiver kind and property name (top 40):");
    for ((site, kind, name), n) in names.into_iter().take(40) {
        let _ = writeln!(out, "  {:<20} {kind:<9} {name:<32} {n:>10}", site.name());
    }
    out
}

/// HIWAVE PATCH (vm-stats): how many times the opcode named `name` ran on this thread; `None`
/// when the counters are off or no opcode has that name, so a misspelt name never reads as 0. The
/// report lists only the 40 most run; this answers for any opcode (a test's count).
pub fn opcode_count(name: &str) -> Option<u64> {
    if !enabled() {
        return None;
    }
    let byte = (0..=255u8).find(|b| crate::vm::opcode::Opcode::decode(*b).as_str() == name)?;
    Some(STATS.with(|s| s.borrow().ops[byte as usize]))
}

/// HIWAVE PATCH (sg-bench): every non-zero opcode count on this thread when counting is on
/// (`RUSTKIT_WORK_COUNTERS=1` or `RUSTKIT_VM_STATS=1`); `None` when counters are off.
#[must_use]
pub fn opcodes_snapshot() -> Option<Vec<(&'static str, u64)>> {
    if !counting() {
        return None;
    }
    Some(STATS.with(|s| {
        let s = s.borrow();
        let mut out: Vec<(&'static str, u64)> = s
            .ops
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .map(|(b, n)| (crate::vm::opcode::Opcode::decode(b as u8).as_str(), *n))
            .collect();
        out.sort_by_key(|(name, _)| *name);
        out
    }))
}

/// HIWAVE PATCH (sg-bench): inline-cache misses summed by site on this thread when
/// `RUSTKIT_VM_STATS=1`; `None` when vm-stats is off.
#[must_use]
pub fn ic_misses_by_site() -> Option<Vec<(&'static str, u64)>> {
    if !enabled() {
        return None;
    }
    Some(STATS.with(|s| {
        let s = s.borrow();
        let mut by_site: std::collections::BTreeMap<&'static str, u64> = std::collections::BTreeMap::new();
        for ((site, _cacheable), n) in &s.misses {
            *by_site.entry(site.name()).or_insert(0) += *n;
        }
        by_site.into_iter().collect()
    }))
}

/// The counters so far, as text; empty when `RUSTKIT_VM_STATS` is not set.
pub fn report() -> String {
    if !enabled() {
        return String::new();
    }
    STATS.with(|s| render(&s.borrow()))
}
