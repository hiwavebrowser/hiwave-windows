//! # RustKit JS
//!
//! JavaScript engine integration for the RustKit browser engine.
//!
//! ## Design Goals
//!
//! 1. **Engine abstraction**: Support multiple JS engines (Boa, V8)
//! 2. **Web API compatibility**: console, setTimeout, etc.
//! 3. **Safe interop**: Controlled boundary between Rust and JS
//! 4. **Async support**: Event loop integration

pub mod control;
mod import_map;
#[cfg(feature = "boa")]
mod module;
#[cfg(feature = "boa")]
pub use import_map::ImportMap;
pub use module::{DynamicImportFailure, FetchedModule, ModuleHandle, ModuleState};
pub use control::{mono_us, ThreadStamp, ViewControl, Watchdog};
#[cfg(feature = "boa")]
pub use bytes::PixelSlot;
#[cfg(feature = "boa")]
mod executor;
#[cfg(feature = "boa")]
mod describe;
#[cfg(feature = "boa")]
mod rejections;
#[cfg(feature = "boa")]
mod diag;
mod host_calls;
pub use host_calls::{
    host_call_exclude, host_call_rows, host_call_rows_since, host_call_totals, set_host_call_timing, HostCallRow,
    HostCallTotals,
};
#[cfg(feature = "boa")]
mod bytes;
/// Native handles (DOM-NODE-TABLE): a JS object owning a Rust value while it lives.
#[cfg(feature = "boa")]
pub mod handle;
mod source_context;
#[cfg(feature = "boa")]
pub use diag::{standard_name, STANDARD_ERROR_NAMES};
#[cfg(all(test, feature = "boa"))]
mod module_tests;
#[cfg(all(test, feature = "boa"))]
mod wasm_tests;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;
use tracing::{debug, info, trace};

thread_local! {
    static DIAG_TURN: Cell<&'static str> = const { Cell::new("") };
    static DIAG_JOB: Cell<&'static str> = const { Cell::new("") };
    static DIAG_NAV: Cell<u64> = const { Cell::new(0) };
}

/// The kind of turn whose script is running: `load`, `live`, `navigation-teardown`.
/// Empty when no turn has been marked. Restored when the guard drops.
pub fn set_diag_turn(turn: &'static str) {
    DIAG_TURN.with(|cell| cell.set(turn));
}

pub fn diag_turn() -> &'static str {
    DIAG_TURN.with(Cell::get)
}

/// The job inside the turn: `timer`, `microtask`, or empty.
pub fn set_diag_job(job: &'static str) {
    DIAG_JOB.with(|cell| cell.set(job));
}

pub fn diag_job() -> &'static str {
    DIAG_JOB.with(Cell::get)
}

/// Navigation id of the document the window thread is loading or showing.
pub fn set_diag_nav(nav: u64) {
    DIAG_NAV.with(|cell| cell.set(nav));
}

pub fn diag_nav() -> u64 {
    DIAG_NAV.with(Cell::get)
}

thread_local! {
    static DIAG_CONTROL: std::cell::RefCell<Option<Arc<control::ViewControl>>> =
        const { std::cell::RefCell::new(None) };
    static DIAG_STAMP: std::cell::RefCell<Option<Arc<control::ThreadStamp>>> =
        const { std::cell::RefCell::new(None) };
    static DEADLINE_TRIP_US: Cell<u64> = const { Cell::new(0) };
    /// SYNC-XHR: microseconds this thread has spent inside script waiting outside it (a
    /// synchronous request's network wait), ever; see [`outside_script_us`].
    static OUTSIDE_SCRIPT_US: Cell<u64> = const { Cell::new(0) };
}

/// SYNC-XHR: microseconds this thread has spent, while running script, waiting outside it (a
/// synchronous request's network wait), counted since the thread started. An embedder that
/// charges script time reads it before and after an execution and leaves the difference out.
pub fn outside_script_us() -> u64 {
    OUTSIDE_SCRIPT_US.with(Cell::get)
}

fn note_deadline_trip() {
    DEADLINE_TRIP_US.with(|at| at.set(control::mono_us()));
}

fn clear_deadline_trip() {
    DEADLINE_TRIP_US.with(|at| at.set(0));
}

/// `word=… turn_id=… setter=… setter_target=… setter_age_us=… wall_us=… turn_budget_us=… deadline_age_us=… depth=… host_depth=… recursion_limit=… host_limit=… max_depth=…`
/// for an interrupt log. Empty clocks read as `-` or zero when nothing is armed.
/// `depth` is the JavaScript frame count at the last recursion check, and
/// `recursion_limit` is the frame cap that check used.
pub fn interrupt_attribution() -> String {
    let (word, setter, setter_at, setter_target) = DIAG_CONTROL.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|control| control.word_writer())
            .unwrap_or((0, "-", 0, 0))
    });
    let (turn, wall, turn_budget) = DIAG_STAMP.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|stamp| stamp.timing())
            .unwrap_or((0, 0, 0))
    });
    let now = control::mono_us();
    let setter_age = if setter_at == 0 {
        0
    } else {
        now.saturating_sub(setter_at)
    };
    let deadline_age = DEADLINE_TRIP_US.with(|at| {
        let tripped = at.get();
        if tripped == 0 {
            None
        } else {
            Some(now.saturating_sub(tripped))
        }
    });
    let target = if setter_target == control::ALL {
        "all".to_string()
    } else {
        setter_target.to_string()
    };
    let deadline = deadline_age
        .map(|age| age.to_string())
        .unwrap_or_else(|| "-".to_string());
    #[cfg(feature = "boa")]
    let depth = recursion_depth_log();
    #[cfg(not(feature = "boa"))]
    let depth = "depth=- host_depth=- recursion_limit=- host_limit=- max_depth=-".to_string();
    format!(
        "word={word} turn_id={turn} setter={setter} setter_target={target} setter_age_us={setter_age} wall_us={wall} turn_budget_us={turn_budget} deadline_age_us={deadline} {depth}"
    )
}

/// Sets [`diag_turn`] and puts the previous kind back on drop.
pub struct DiagTurn {
    prev: &'static str,
}

impl DiagTurn {
    pub fn enter(turn: &'static str) -> Self {
        let prev = diag_turn();
        set_diag_turn(turn);
        Self { prev }
    }
}

impl Drop for DiagTurn {
    fn drop(&mut self) {
        set_diag_turn(self.prev);
    }
}

/// Sets [`diag_job`] and puts the previous job back on drop.
pub struct DiagJob {
    prev: &'static str,
}

impl DiagJob {
    pub fn enter(job: &'static str) -> Self {
        let prev = diag_job();
        set_diag_job(job);
        Self { prev }
    }
}

impl Drop for DiagJob {
    fn drop(&mut self) {
        set_diag_job(self.prev);
    }
}

/// HIWAVE PATCH (vm-stats): the interpreter's counters as text (opcode counts, inline-cache misses
/// by site, receiver kind and identifier-like property name), collected when `RUSTKIT_VM_STATS=1` is
/// set in the environment; empty otherwise. Diagnostic only.
#[cfg(feature = "boa")]
pub fn vm_stats_report() -> String {
    boa_engine::vm_stats::report()
}

/// Without the Boa engine there is nothing to report.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_report() -> String {
    String::new()
}

/// Units of JavaScript work this thread has run (HIWAVE PATCH (work count): one per function call
/// and one per loop back-edge), wrapping. The same script on the same input counts the same units on
/// any machine, so a capture's script budget can be charged in them (CAPTURE-SCRIPT-BUDGET).
#[cfg(feature = "boa")]
pub fn work_units() -> u64 {
    boa_engine::vm_stats::work_units()
}

/// Without the Boa engine no script runs.
#[cfg(not(feature = "boa"))]
pub fn work_units() -> u64 {
    0
}

/// P4 work counters: bytecode ops this thread has run, wrapping (take the difference of two
/// readings), with `RUSTKIT_WORK_COUNTERS=1` (or `RUSTKIT_VM_STATS=1`); `None` with the counters
/// off. HIWAVE PATCH (work counters) in Boa.
#[cfg(feature = "boa")]
pub fn bytecode_ops() -> Option<u64> {
    boa_engine::vm_stats::opcodes_run()
}

/// Without the Boa engine there are no counters.
#[cfg(not(feature = "boa"))]
pub fn bytecode_ops() -> Option<u64> {
    None
}

/// P4 work counters part 2: the garbage collector's work on one thread so far, wrapping (take the
/// difference of two readings with [`GcWork::since`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GcWork {
    /// Values the collector allocated (`Gc`, ephemerons).
    pub allocations: u64,
    /// The bytes those allocations took (their boxes' sizes).
    pub allocated_bytes: u64,
    /// Collections run.
    pub collections: u64,
    /// The bytes each collection left alive, summed over the collections (the heap they marked).
    pub survivor_bytes: u64,
    /// The most bytes any one collection left alive since the thread started: a maximum, which
    /// [`GcWork::since`] keeps as it is rather than subtracting.
    pub peak_survivor_bytes: u64,
}

impl GcWork {
    /// What was added since `before` (an earlier reading on the same thread).
    #[must_use]
    pub fn since(&self, before: &Self) -> Self {
        Self {
            allocations: self.allocations.wrapping_sub(before.allocations),
            allocated_bytes: self.allocated_bytes.wrapping_sub(before.allocated_bytes),
            collections: self.collections.wrapping_sub(before.collections),
            survivor_bytes: self.survivor_bytes.wrapping_sub(before.survivor_bytes),
            peak_survivor_bytes: self.peak_survivor_bytes,
        }
    }
}

/// P4 work counters part 2: the garbage collector's work on this thread so far, with the work
/// counters on (as [`bytecode_ops`]); `None` with them off. HIWAVE PATCH (work counters) in boa_gc.
#[cfg(feature = "boa")]
pub fn gc_work() -> Option<GcWork> {
    bytecode_ops()?;
    let w = boa_engine::gc::work_counts();
    Some(GcWork {
        allocations: w.allocations,
        allocated_bytes: w.allocated_bytes,
        collections: w.collections,
        survivor_bytes: w.survivor_bytes,
        peak_survivor_bytes: w.peak_survivor_bytes,
    })
}

/// Without the Boa engine there are no counters.
#[cfg(not(feature = "boa"))]
pub fn gc_work() -> Option<GcWork> {
    None
}

/// P4 work counters: one full collection now, with the work counters on, and the bytes it left
/// alive (this thread's live GC heap); `None` with the counters off. A harness runs it once at its
/// end (jsbench after its iterations, parity-capture through the engine) after reading its other
/// counters: what a page or program keeps alive is what is still alive then.
pub fn gc_final_live_bytes() -> Option<u64> {
    bytecode_ops()?;
    gc_collect_live_bytes()
}

/// One full collection on this thread now, and the bytes it left alive (boa_gc's own count, HIWAVE
/// PATCH (work counters), kept whatever the flag). For [`gc_final_live_bytes`] and the engine's
/// final collection, which gate it on their own flags; `None` without the Boa engine.
#[cfg(feature = "boa")]
pub fn gc_collect_live_bytes() -> Option<u64> {
    let before = boa_engine::gc::work_counts().survivor_bytes;
    boa_engine::gc::force_collect();
    Some(boa_engine::gc::work_counts().survivor_bytes.wrapping_sub(before))
}

/// Without the Boa engine there is no collector.
#[cfg(not(feature = "boa"))]
pub fn gc_collect_live_bytes() -> Option<u64> {
    None
}

/// HIWAVE PATCH (vm-stats): how many times the opcode named `name` ran on this thread, with
/// `RUSTKIT_VM_STATS=1`; `None` when the counters are off or `name` is no opcode. Diagnostic only.
#[cfg(feature = "boa")]
pub fn vm_stats_opcode_count(name: &str) -> Option<u64> {
    boa_engine::vm_stats::opcode_count(name)
}

/// Without the Boa engine there are no counters.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_opcode_count(_name: &str) -> Option<u64> {
    None
}

/// HIWAVE PATCH (sg-bench): every non-zero `(opcode_name, count)` on this thread when work
/// counters or vm-stats are enabled; `None` when counters are off.
#[cfg(feature = "boa")]
pub fn vm_stats_opcodes() -> Option<Vec<(&'static str, u64)>> {
    boa_engine::vm_stats::opcodes_snapshot()
}

/// Without the Boa engine there are no counters.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_opcodes() -> Option<Vec<(&'static str, u64)>> {
    None
}

/// HIWAVE PATCH (sg-bench): inline-cache misses summed by site on this thread when
/// `RUSTKIT_VM_STATS=1`; `None` when vm-stats is off.
#[cfg(feature = "boa")]
pub fn vm_stats_ic_misses() -> Option<Vec<(&'static str, u64)>> {
    boa_engine::vm_stats::ic_misses_by_site()
}

/// Without the Boa engine there are no counters.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_ic_misses() -> Option<Vec<(&'static str, u64)>> {
    None
}

/// The interpreter's code-block flags that are not one bit or share a bit with another, and how
/// many flags there are (two patches once took the same bits). Tests.
#[cfg(feature = "boa")]
#[doc(hidden)]
pub fn code_block_flag_clashes() -> (Vec<&'static str>, usize) {
    boa_engine::vm::code_block_flag_clashes()
}

/// HIWAVE PATCH (func-env-alloc): the eval-added lists function environments made on this thread so
/// far (a call with no direct eval makes none). Tests.
#[cfg(feature = "boa")]
#[doc(hidden)]
pub fn function_env_eval_lists_made() -> u64 {
    boa_engine::environments::eval_lists_made()
}

/// HIWAVE PATCH (ic-mono): inline-cache lookups that walked an entry list so far in this process,
/// counted with `RUSTKIT_VM_STATS=1` (a monomorphic hit does not walk it). Tests.
#[cfg(feature = "boa")]
pub fn vm_stats_ic_list_lookups() -> u64 {
    boa_engine::vm_stats::ic_list_lookups()
}

/// Without the Boa engine there are no caches.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_ic_list_lookups() -> u64 {
    0
}

/// HIWAVE PATCH (ic-proto-chain): `GetPropertyByName` inline-cache misses so far in this process,
/// counted with `RUSTKIT_VM_STATS=1`. Tests.
#[cfg(feature = "boa")]
pub fn vm_stats_get_by_name_misses() -> u64 {
    boa_engine::vm_stats::get_by_name_misses()
}

/// Without the Boa engine there are no caches.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_get_by_name_misses() -> u64 {
    0
}

/// HIWAVE PATCH (ic-hit-handle): `GetPropertyByName` reads that cloned the receiver's register
/// so far in this process, counted with `RUSTKIT_VM_STATS=1`. Tests.
#[cfg(feature = "boa")]
pub fn vm_stats_get_by_name_handle_clones() -> u64 {
    boa_engine::vm_stats::get_by_name_handle_clones()
}

/// Without the Boa engine there are no caches.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_get_by_name_handle_clones() -> u64 {
    0
}

/// HIWAVE PATCH (ic-mono-epoch): monomorphic inline-cache hits that checked their shape's weak
/// reference so far in this process, counted with `RUSTKIT_VM_STATS=1`. Tests.
#[cfg(feature = "boa")]
pub fn vm_stats_ic_mono_weak_checks() -> u64 {
    boa_engine::vm_stats::ic_mono_weak_checks()
}

/// Without the Boa engine there are no caches.
#[cfg(not(feature = "boa"))]
pub fn vm_stats_ic_mono_weak_checks() -> u64 {
    0
}

/// HIWAVE PATCH (regex-exec-result): in this process, `(allocations, one-at-a-time property
/// definitions)` that `RegExp.prototype.exec` made building its result objects. Tests.
#[cfg(feature = "boa")]
#[doc(hidden)]
pub fn regexp_exec_result_counts() -> (u64, u64) {
    boa_engine::vm_stats::regexp_exec_result_counts()
}

/// Without the Boa engine nothing is counted.
#[cfg(not(feature = "boa"))]
#[doc(hidden)]
pub fn regexp_exec_result_counts() -> (u64, u64) {
    (0, 0)
}

/// How many times a regular expression pattern has been compiled to a matcher in this process (a
/// regex literal evaluated again, `new RegExp(...)`, `RegExp.prototype.compile`). Diagnostic and tests.
#[cfg(feature = "boa")]
pub fn regexp_compile_count() -> u64 {
    boa_engine::vm_stats::regexp_compiles()
}

/// Without the Boa engine nothing is compiled here.
#[cfg(not(feature = "boa"))]
pub fn regexp_compile_count() -> u64 {
    0
}

/// Install the function Boa calls when an interrupt path fires. A null hook
/// leaves those paths silent. The hook itself decides whether to write.
#[cfg(feature = "boa")]
pub fn set_interrupt_diag(hook: Option<boa_engine::interrupt_diag::InterruptDiag>) {
    boa_engine::interrupt_diag::set_interrupt_diag(hook);
}

#[cfg(not(feature = "boa"))]
pub fn set_interrupt_diag(_hook: Option<fn(&'static str, &'static str, &'static str)>) {}

/// Install the function Boa calls the first time a host-reentry climb crosses
/// 256, 512, or 1000. A null hook leaves the climb silent.
#[cfg(feature = "boa")]
pub fn set_host_stack_diag(hook: Option<boa_engine::host_stack::HostStackDiag>) {
    boa_engine::host_stack::set_host_stack_diag(hook);
}

#[cfg(not(feature = "boa"))]
pub fn set_host_stack_diag(_hook: Option<fn(usize, &str, &str)>) {}

/// Record host-reentry names only while this is set.
#[cfg(feature = "boa")]
pub fn set_host_stack_armed(on: bool) {
    boa_engine::host_stack::set_host_stack_armed(on);
}

#[cfg(not(feature = "boa"))]
pub fn set_host_stack_armed(_on: bool) {}

/// Move the first host-stack log mark. `None` restores 256.
#[cfg(feature = "boa")]
pub fn set_host_stack_first_mark(mark: Option<usize>) {
    boa_engine::host_stack::set_host_stack_first_mark(mark);
}

#[cfg(not(feature = "boa"))]
pub fn set_host_stack_first_mark(_mark: Option<usize>) {}

/// Errors that can occur in JS operations.
#[derive(Error, Debug)]
pub enum JsError {
    #[error("Execution error: {0}")]
    ExecutionError(String),

    #[error("Parse error: {0}")]
    ParseError(String),

    #[error("Type error: {0}")]
    TypeError(String),

    #[error("Engine not initialized")]
    NotInitialized,
}

/// Unique identifier for a timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimerId(u64);

impl TimerId {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        Self(COUNTER.fetch_add(1, Ordering::Relaxed))
    }

    pub fn raw(&self) -> u64 {
        self.0
    }
}

/// A JavaScript value.
#[derive(Debug, Clone)]
pub enum JsValue {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(String),
    Object,
    Array,
    Function,
}

impl JsValue {
    pub fn is_truthy(&self) -> bool {
        match self {
            JsValue::Undefined | JsValue::Null => false,
            JsValue::Boolean(b) => *b,
            JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
            JsValue::String(s) => !s.is_empty(),
            _ => true,
        }
    }
}

/// Console log levels.
#[derive(Debug, Clone, Copy)]
pub enum LogLevel {
    Log,
    Info,
    Warn,
    Error,
    Debug,
}

/// Where in a script something happened: the path the script was evaluated
/// under ([`JsRuntime::evaluate_script_named`], a module's URL) and a
/// 1-based line and column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptPosition {
    pub path: String,
    pub line: u32,
    pub column: u32,
}

/// One of the page's frames on a stack: its position, and the function's
/// name only when error text is kept ([`JsRuntime::set_error_reports`]; a
/// name is the page's text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFrame {
    pub function: Option<String>,
    pub at: ScriptPosition,
}

/// The stacks of a `console.error` call (with error reports on; empty
/// otherwise), innermost first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsoleStacks {
    /// The page's frames that made the call.
    pub caller: Vec<ScriptFrame>,
    /// The first error argument's own frames: where it was made (a page
    /// that catches an error and logs it, as frameworks do, logs this).
    pub error: Vec<ScriptFrame>,
}

/// Console output handler: the level, the arguments formatted and joined,
/// the calling script's position when the caller was in a named script,
/// and a `console.error`'s stacks.
pub type ConsoleHandler = Box<dyn Fn(LogLevel, &str, Option<&ScriptPosition>, &ConsoleStacks) + Send + Sync>;

/// Whether console calls reach the handler as they are made
/// ([`JsRuntime::set_console_live`]).
pub type ConsoleLive = Box<dyn Fn() -> bool + Send + Sync>;

/// A page error for diagnostics: an exception no script caught (in a
/// script, a module, a listener or a timer) or a promise rejected with no
/// handler. By default it holds no text the page chose (see `diag`): the
/// thrown value's type, a standard error name, a message's length, and the
/// positions of the page's frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorReport {
    /// What was thrown: `error`, `string`, `number`, `bigint`, `boolean`,
    /// `symbol`, `null`, `undefined`, `object`, `array` or `function`.
    pub value: &'static str,
    /// An error's `name` when it is a standard one, else `Error`; `None`
    /// for a value that is not an error.
    pub name: Option<&'static str>,
    /// The message text: only with error text kept
    /// ([`JsRuntime::set_error_reports`]). Never chosen by what the text
    /// says: an error that reached page script is the page's.
    pub message: Option<String>,
    /// The message's length in characters (an error's `message`, a thrown
    /// string).
    pub message_len: Option<usize>,
    /// The page's frames, innermost first: only positions in scripts the
    /// engine evaluated, never a function name.
    pub frames: Vec<ScriptPosition>,
    /// Each of `frames`' function names, in step with it, only with error
    /// text kept (else empty); `None` for top-level code or a function
    /// with no name.
    pub functions: Vec<Option<String>>,
    /// The first of `frames` is where it was thrown. Not so when the
    /// innermost page code is in no script of its own (`eval` code, an
    /// `on*` attribute's handler): it then has no position, and is never
    /// given its caller's.
    pub located: bool,
    /// A promise rejected with no handler.
    pub rejection: bool,
    /// A module that threw after a top-level `await` outlived the step that
    /// ran it: its path.
    pub module: Option<String>,
    /// The page cancelled the event fired for it (`error`: `window.onerror`
    /// returned true, or a listener called `preventDefault`;
    /// `unhandledrejection` likewise). A console
    /// shows no such error; a record of what a page threw still has it.
    pub canceled: bool,
}

/// Timer callback.
pub type TimerCallback = Box<dyn FnOnce() + Send + 'static>;

/// A Rust function callable from script. It sees its arguments as plain
/// values (objects arrive as the payload-less `Object`/`Array`/`Function`),
/// and whatever it returns other than a primitive reaches script as
/// `undefined`. That keeps every Boa-managed value on the Boa side: a host
/// function can capture Rust state freely but can never hold a JS object.
pub type HostFunction = Box<dyn Fn(&[JsValue]) -> JsValue>;

/// A function answering with a native handle's value
/// ([`JsRuntime::register_handle_function`]); `None` answers `null`.
pub type HandleFunction = Box<dyn Fn(&[JsValue]) -> Option<Box<dyn std::any::Any>>>;

/// One group for a [`GroupFunction`]: the keys of the objects that go to a group's token, and
/// the Rust value the token's own handle owns (DOM-NODE-TABLE: a detached tree's root, its
/// wrapped nodes, and the root's pin).
pub struct HandleGroup {
    pub key: u32,
    pub members: Vec<u32>,
    pub payload: Box<dyn std::any::Any>,
}

/// The groups a [`JsRuntime::register_group_function`] call moves.
pub type GroupFunction = Box<dyn Fn(&[JsValue]) -> Vec<HandleGroup>>;

/// A [`HostFunction`] that is also handed the page's frames that led to the call,
/// innermost first ([`JsRuntime::register_host_function_with_stack`]).
pub type HostFunctionWithStack = Box<dyn Fn(&[JsValue], Vec<ScriptFrame>) -> JsValue>;

/// A [`HostFunction`] that is also told where in the page's script it was
/// called from ([`JsRuntime::register_host_function_with_caller`]).
pub type HostFunctionWithCaller = Box<dyn Fn(&[JsValue], Option<ScriptPosition>) -> JsValue>;

thread_local! {
    static NATIVE_STACK_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Tell runtimes made on this thread how much native stack a script turn may use before a
/// built-in that recurses in Rust (JSON.stringify of nested arrays, `flat`, a Proxy chain, the
/// parser) throws a `RangeError` instead of overflowing the thread. Call it first thing on a
/// thread whose stack size you chose; about half of it leaves room for the host's own frames. A
/// thread that never calls it gets Boa's 1 MiB, which fits any 2 MiB thread.
pub fn set_thread_native_stack_budget(bytes: Option<usize>) {
    NATIVE_STACK_BUDGET.with(|budget| budget.set(bytes));
}

fn stack_addr() -> usize {
    let slot = 0u8;
    &slot as *const u8 as usize
}

thread_local! {
    static REENTRY_ORIGIN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

static REENTRY_USED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn reentry_reset() {
    REENTRY_ORIGIN.with(|origin| origin.set(stack_addr()));
    REENTRY_USED.store(0, std::sync::atomic::Ordering::Relaxed);
}

fn reentry_note(_depth: usize) {
    let used = REENTRY_ORIGIN.with(|origin| origin.get().saturating_sub(stack_addr()));
    REENTRY_USED.fetch_max(used, std::sync::atomic::Ordering::Relaxed);
}

/// Native-stack bytes the re-entry probe has climbed on this process.
/// Zero until a test installs the probe and runs it.
pub fn reentry_stack_used() -> usize {
    REENTRY_USED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Pending timer.
#[allow(dead_code)]
struct PendingTimer {
    callback: String, // JS code to execute
    delay: Duration,
    repeat: bool,
}

/// Most rounds of rejection events one turn's end announces: the first is
/// everything the turn left pending, each later one what the listeners of
/// the one before rejected ([`JsRuntime::set_rejection_events`]).
#[cfg(feature = "boa")]
const MAX_REJECTION_ROUNDS: usize = 16;

/// Default maximum number of loop iterations/pumps per `run_jobs` call.
pub const DEFAULT_MAX_JOB_ITERATIONS: u64 = 10_000;

/// A function the embedder keeps in a runtime ([`JsRuntime::keep_function`]) and calls by handle. The
/// handle names the runtime that issued it; another runtime refuses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptFunction {
    runtime: u64,
    index: usize,
}

/// A process-wide id for each runtime, which its kept-function handles carry.
fn next_runtime_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Whether an error `run_jobs` handed back from a script's jobs fails the script that drained them: an engine
/// runtime limit (loop iterations, recursion, stack size, the interrupt), found by its kind, and the executor's
/// own job-queue limit and timeout, which are range errors it words itself. Matching the text for "limit"
/// missed `RuntimeLimitError: reached the maximum number of iteration loops`, so a runaway job after an
/// `await` came back as success.
#[cfg(feature = "boa")]
fn job_error_fails_the_script(err: &boa_engine::JsError) -> bool {
    matches!(err.as_engine(), Some(boa_engine::error::EngineError::RuntimeLimit(_)))
        || err.to_string().contains("Job queue")
}

/// JavaScript runtime configuration.
#[derive(Clone, Debug)]
pub struct JsRuntimeConfig {
    /// Enable strict mode.
    pub strict_mode: bool,
    /// Maximum execution time for script evaluation and job processing.
    pub timeout: Option<Duration>,
    /// Maximum number of job iterations per `run_jobs` call before halting runaway recursion.
    pub max_job_iterations: u64,
}

impl Default for JsRuntimeConfig {
    fn default() -> Self {
        Self {
            strict_mode: false,
            timeout: None,
            max_job_iterations: DEFAULT_MAX_JOB_ITERATIONS,
        }
    }
}

/// A wall-clock time after which the host stops answering script (see
/// [`JsRuntime::set_execution_deadline`]), and whether that has happened.
#[derive(Default)]
struct ExecutionDeadline {
    at: std::cell::Cell<Option<std::time::Instant>>,
    hit: std::cell::Cell<bool>,
    /// How long after `at` the first refused host call came.
    late: std::cell::Cell<Option<std::time::Duration>>,
    /// The view's interrupt word ([`JsRuntime::set_view_control`]), which
    /// another thread may set. Boa reads it itself, at every call
    /// (host calls included) and loop back-edge; this copy says whether it
    /// was what stopped the script.
    control: std::cell::RefCell<Option<Arc<control::ViewControl>>>,
    /// The turn running now ([`JsRuntime::begin_turn`]); 0 = none.
    turn: std::cell::Cell<u64>,
    /// Whether Boa compares the word with `turn` now: not during
    /// bookkeeping ([`JsRuntime::evaluate_bookkeeping`]).
    armed: std::cell::Cell<bool>,
    /// The stamp the open turn is on, for the grace turn after a stop.
    stamp: std::cell::RefCell<Option<Arc<control::ThreadStamp>>>,
    /// Whether this turn's grace turn has been opened.
    graced: std::cell::Cell<bool>,
}

impl ExecutionDeadline {
    /// Whether the view's interrupt word stops the running turn.
    fn interrupted(&self) -> bool {
        self.control
            .borrow()
            .as_ref()
            .is_some_and(|control| control.stops(self.turn.get()))
    }
}

/// One global environment of a [`JsRuntime`]: its own global object, its own
/// `Object`, `Array` and every other intrinsic. A runtime starts with one
/// ([`RealmId::MAIN`]); a same-origin nested document gets another
/// ([`JsRuntime::create_realm`]). Realms of one runtime share its heap, its
/// job queue and its limits, so their objects can hold each other and call
/// each other directly (HTML: one agent, several realms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RealmId(usize);

/// The most host-script bodies kept compiled for one realm (see
/// `JsRuntime::host_fns`). The engine's fixed bodies are a few dozen; a body
/// with a value written into it is compiled again for each value, and the
/// cache starts over when it fills.
#[cfg(feature = "boa")]
const HOST_FN_CAP: usize = 256;

impl RealmId {
    /// The realm the runtime was created with.
    pub const MAIN: RealmId = RealmId(0);
}

/// JavaScript runtime that wraps the underlying engine.
pub struct JsRuntime {
    /// The realms made so far, by id; `None` once dropped. `[0]` is the
    /// main realm.
    #[cfg(feature = "boa")]
    realms: Vec<Option<boa_engine::realm::Realm>>,
    /// The realm evaluation and host-function registration act in.
    current_realm: RealmId,
    #[cfg(feature = "boa")]
    context: boa_engine::Context,
    /// Each realm's WebAssembly store (WASM W1), by realm index: owned here
    /// and dropped with its realm (`drop_realm`), so it never roots a realm
    /// from inside the garbage-collected graph.
    #[cfg(feature = "boa")]
    wasm: std::collections::HashMap<usize, std::rc::Rc<rustkit_wasm::WasmRealm>>,
    /// The module host (see `module`): imports the graph asks for are
    /// recorded here for the embedder to fetch.
    #[cfg(feature = "boa")]
    modules: module::ModuleHost,
    #[cfg(feature = "boa")]
    executor: std::rc::Rc<executor::HostJobExecutor>,
    config: JsRuntimeConfig,
    /// The microtask job cap while a watchdog turn is open (H19c): a drain that the budget
    /// interrupt bounds may run this many jobs. 0 = no raise: the config's cap holds always.
    armed_job_cap: u64,
    console_handler: Option<Arc<ConsoleHandler>>,
    console_shape_handler: Option<Arc<ConsoleHandler>>,
    /// [`set_console_live`](Self::set_console_live)'s predicate, kept so the
    /// live delivery is rebuilt whenever a handler is set.
    console_live: Option<Arc<ConsoleLive>>,
    timers: Arc<Mutex<HashMap<TimerId, PendingTimer>>>,
    globals: HashMap<String, JsValue>,
    deadline: std::rc::Rc<ExecutionDeadline>,
    #[cfg(feature = "boa")]
    rejections: std::rc::Rc<rejections::RejectionHooks>,
    /// Rejections are being announced ([`Self::notify_rejections`]): the
    /// turn ends inside it do not start another round.
    #[cfg(feature = "boa")]
    announcing_rejections: bool,
    #[cfg(feature = "boa")]
    diag: std::rc::Rc<diag::Diagnostics>,
    /// The natives the embedder's own scripts are handed
    /// ([`evaluate_with_host`](Self::evaluate_with_host)); page script
    /// never sees this object.
    #[cfg(feature = "boa")]
    host: boa_engine::JsObject,
    /// The host object of each realm after the first, by realm index: the
    /// embedder's scripts keep their entry points on it, so each document
    /// needs its own.
    #[cfg(feature = "boa")]
    realm_hosts: Vec<Option<boa_engine::JsObject>>,
    /// The host scripts compiled so far (`host_function`: host turns and
    /// host bookkeeping), by realm index and wrapped source: each is
    /// compiled once per realm, not once per turn.
    /// The engine runs the same few bodies on every pump turn, and the parse
    /// tree, source and bytecode of a script compiled for each turn are
    /// malloc the collector does not count, so they piled up between its
    /// collections (IDLE-GROWTH). Capped at `HOST_FN_CAP` bodies a realm
    /// for callers that write values into the body; dropped with the realm.
    #[cfg(feature = "boa")]
    host_fns: std::collections::HashMap<usize, std::collections::HashMap<Box<str>, boa_engine::JsObject>>,
    /// Bytes left for the embedder's scripts to take by key (`__rk.takeBytes`):
    /// a response body crosses into script as one buffer, not as text.
    #[cfg(feature = "boa")]
    byte_stash: bytes::Stash,
    /// Canvas pixels on their way to or from script (see `bytes::PixelSlot`).
    #[cfg(feature = "boa")]
    pixel_slot: bytes::PixelSlot,
    /// SYNC-XHR: the embedder's handler for a synchronous network request
    /// (`__rk.netSync`), shared by every realm of this runtime.
    #[cfg(feature = "boa")]
    sync_net: SyncNet,
    /// DIALOGS: the embedder's handler for an alert, confirm or prompt
    /// (`__rk.modal`), shared by every realm of this runtime.
    #[cfg(feature = "boa")]
    modal: Modal,
    /// What stands behind the page's blob URLs (see `bytes::Blobs`).
    #[cfg(feature = "boa")]
    blobs: bytes::Blobs,
    /// Page script text, only while an embedder has asked to quote it in
    /// an error log. See [`JsRuntime::set_capture_script_sources`].
    sources: source_context::ScriptSources,
    /// A test's view of every source handed to the engine (`tap_sources`).
    source_tap: Option<std::rc::Rc<dyn Fn(&str)>>,
    /// BINDINGS-PARSE-ONCE: embedder sources (the bindings' own scripts, not a page's) this runtime
    /// parsed from source text so far. A realm build installs the same sources in every realm.
    embedder_parses: u64,
    /// Functions the embedder kept ([`JsRuntime::keep_function`]), called by handle.
    #[cfg(feature = "boa")]
    kept: Vec<boa_engine::JsObject>,
    /// This runtime's id, carried by the handles it issues.
    kept_owner: u64,
}

/// M2: dropping a runtime lets its realm go. The realm's natives (console,
/// the host object) hold the runtime's `Diagnostics` in an `Rc`, and that
/// holds the realm's `Error.prototype.stack` getter: a GC handle owned from
/// Rust, so a root. Left alone, the getter keeps the realm, the realm keeps
/// the natives and the natives keep the getter, and every document's realm
/// (its compiled bindings, its DOM wrappers and through them the
/// `Document`) outlived it: ~10 MB a navigation in the app. Taking the
/// getter breaks the cycle; the next collection frees the realm.
#[cfg(feature = "boa")]
impl Drop for JsRuntime {
    fn drop(&mut self) {
        self.diag.stack_getter.borrow_mut().take();
        handle::release_collected();
    }
}

#[cfg(all(feature = "boa", not(feature = "script-phase-tracing")))]
#[inline(always)]
fn script_phase<T>(_phase: &'static str, _bytes: usize, run: impl FnOnce() -> T) -> T {
    run()
}

#[cfg(feature = "script-phase-tracing")]
fn script_phase<T>(phase: &'static str, bytes: usize, run: impl FnOnce() -> T) -> T {
    if !tracing::enabled!(target: "rustkit_js::script_phases", tracing::Level::DEBUG) {
        return run();
    }
    let start = std::time::Instant::now();
    let result = run();
    tracing::debug!(target: "rustkit_js::script_phases", phase, bytes,
        elapsed_us = start.elapsed().as_micros() as u64);
    result
}

impl JsRuntime {
    /// Create a new JavaScript runtime.
    pub fn new() -> Result<Self, JsError> {
        Self::with_config(JsRuntimeConfig::default())
    }

    /// Create a new JavaScript runtime with configuration.
    pub fn with_config(config: JsRuntimeConfig) -> Result<Self, JsError> {
        info!("Initializing JavaScript runtime");

        #[cfg(feature = "boa")]
        let modules = module::ModuleHost::default();
        #[cfg(feature = "boa")]
        let executor = std::rc::Rc::new(executor::HostJobExecutor::with_limits(
            config.max_job_iterations,
            config.timeout,
        ));
        #[cfg(feature = "boa")]
        let rejections = std::rc::Rc::new(rejections::RejectionHooks::default());
        #[cfg(feature = "boa")]
        let mut context = boa_engine::Context::builder()
            .host_hooks(rejections.clone())
            .module_loader(modules.loader())
            .job_executor(executor.clone())
            .build()
            .map_err(|e| JsError::ExecutionError(e.to_string()))?;

        #[cfg(feature = "boa")]
        context.strict(config.strict_mode);
        #[cfg(feature = "boa")]
        if let Some(bytes) = NATIVE_STACK_BUDGET.with(std::cell::Cell::get) {
            context.runtime_limits_mut().set_native_stack_budget(bytes);
        }

        // STR-10: running out of frames is a RangeError the page can catch, as in Chrome.
        #[cfg(feature = "boa")]
        context.runtime_limits_mut().set_catchable_stack_overflow(true);
        // A stop runs the `finally` blocks it unwinds through, for the stop
        // grace: a scheduler that posts its next task from a `finally` (as
        // React's does) is otherwise left believing a task is still running,
        // and the page never runs another (2026-10-22).
        #[cfg(feature = "boa")]
        context.set_stop_finally_grace(Some(control::STOP_GRACE));
        #[cfg(feature = "boa")]
        let diag = std::rc::Rc::new(diag::Diagnostics::default());
        #[cfg(feature = "boa")]
        let byte_stash = bytes::Stash::default();
        #[cfg(feature = "boa")]
        let blobs = bytes::Blobs::default();
        #[cfg(feature = "boa")]
        let pixel_slot = bytes::PixelSlot::default();
        let sync_net = SyncNet::default();
        let modal = Modal::default();
        let deadline: std::rc::Rc<ExecutionDeadline> = std::rc::Rc::default();
        #[cfg(feature = "boa")]
        let host = host_object(&diag, &byte_stash, &blobs, &pixel_slot, &sync_net, &modal, &deadline, &mut context);
        // One object every realm's host object holds as `shared`:
        // what the documents of a frame tree must agree on (which events
        // are the engine's) is kept there, not once per realm. Like the
        // host object it inherits from nothing: it is made in the first
        // realm and read in every one.
        #[cfg(feature = "boa")]
        {
            let shared = boa_engine::object::ObjectInitializer::new(&mut context).build();
            shared.set_prototype(None);
            let _ = host.set(boa_engine::js_string!("shared"), shared, false, &mut context);
        }

        let mut runtime = Self {
            #[cfg(feature = "boa")]
            realms: vec![Some(context.realm().clone())],
            current_realm: RealmId::MAIN,
            #[cfg(feature = "boa")]
            context,
            #[cfg(feature = "boa")]
            wasm: std::collections::HashMap::new(),
            #[cfg(feature = "boa")]
            modules,
            #[cfg(feature = "boa")]
            executor,
            config,
            armed_job_cap: 0,
            console_handler: None,
            console_shape_handler: None,
            console_live: None,
            timers: Arc::new(Mutex::new(HashMap::new())),
            globals: HashMap::new(),
            deadline,
            #[cfg(feature = "boa")]
            rejections,
            #[cfg(feature = "boa")]
            announcing_rejections: false,
            #[cfg(feature = "boa")]
            diag,
            #[cfg(feature = "boa")]
            host,
            #[cfg(feature = "boa")]
            realm_hosts: vec![None],
            #[cfg(feature = "boa")]
            host_fns: std::collections::HashMap::new(),
            #[cfg(feature = "boa")]
            byte_stash,
            #[cfg(feature = "boa")]
            pixel_slot,
            sync_net,
            modal,
            #[cfg(feature = "boa")]
            blobs,
            sources: source_context::ScriptSources::default(),
            source_tap: None,
            embedder_parses: 0,
            #[cfg(feature = "boa")]
            kept: Vec::new(),
            kept_owner: next_runtime_id(),
        };

        // Set up built-in APIs
        runtime.setup_console()?;
        #[cfg(feature = "boa")]
        {
            *runtime.diag.stack_getter.borrow_mut() = describe::stack_getter(&runtime.context);
        }

        debug!("JavaScript runtime initialized");
        Ok(runtime)
    }

    /// Make a new realm in this runtime: a fresh global object with the
    /// language's own globals and this runtime's `console`. Everything the
    /// embedder installs per page (host functions, its scripts) it installs
    /// again while the realm is entered.
    pub fn create_realm(&mut self) -> Result<RealmId, JsError> {
        #[cfg(feature = "boa")]
        {
            let realm = self
                .context
                .create_realm()
                .map_err(|e| JsError::ExecutionError(e.to_string()))?;
            self.realms.push(Some(realm));
            let id = RealmId(self.realms.len() - 1);
            let outer = self.enter_realm(id);
            let console = self.setup_console();
            // The new realm's own host object, made in it.
            let host = host_object(&self.diag, &self.byte_stash, &self.blobs, &self.pixel_slot, &self.sync_net, &self.modal, &self.deadline, &mut self.context);
            if let Ok(shared) = self.host.get(boa_engine::js_string!("shared"), &mut self.context) {
                let _ = host.set(boa_engine::js_string!("shared"), shared, false, &mut self.context);
            }
            self.realm_hosts.push(Some(host));
            self.enter_realm(outer);
            console?;
            Ok(id)
        }
        #[cfg(not(feature = "boa"))]
        Err(JsError::NotInitialized)
    }

    /// Make `realm` the one evaluation and host-function registration act
    /// in, and return the one that was. A dropped or unknown realm leaves
    /// things as they are. Only between evaluations: a script that is
    /// running keeps the realm it was started in.
    pub fn enter_realm(&mut self, realm: RealmId) -> RealmId {
        let outer = self.current_realm;
        #[cfg(feature = "boa")]
        match self.realms.get(realm.0) {
            Some(Some(target)) => {
                self.context.enter_realm(target.clone());
                self.current_realm = realm;
                self.diag.realm.set(realm.0);
            }
            // A dropped realm is entered as gone: evaluation errors until
            // the outer realm is entered again (see `realm_gone`).
            Some(None) => self.current_realm = realm,
            None => {}
        }
        outer
    }

    /// The realm entered is one that was dropped: nothing may run in it,
    /// and nothing of another realm may stand in for it.
    fn realm_gone(&self) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        if matches!(self.realms.get(self.current_realm.0), Some(None)) {
            return Err(JsError::ExecutionError("the realm was dropped".into()));
        }
        Ok(())
    }

    /// The realm evaluation acts in now.
    pub fn current_realm(&self) -> RealmId {
        self.current_realm
    }

    /// Define `name` on `holder`'s global object as `target`'s global
    /// object: how one document reaches another's `window` (a frame's
    /// `contentWindow`, a child's `parent`).
    pub fn expose_realm_global(&mut self, holder: RealmId, name: &str, target: RealmId) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            let known = |id: RealmId, realms: &[Option<boa_engine::realm::Realm>]| matches!(realms.get(id.0), Some(Some(_)));
            if !known(holder, &self.realms) || !known(target, &self.realms) {
                return Err(JsError::ExecutionError("no such realm".into()));
            }
            let outer = self.enter_realm(target);
            let global = self.context.global_object();
            self.enter_realm(holder);
            let set = self.context.global_object().set(
                boa_engine::JsString::from(name),
                boa_engine::JsValue::from(global),
                true,
                &mut self.context,
            );
            self.enter_realm(outer);
            set.map(|_| ()).map_err(|e| JsError::ExecutionError(e.to_string()))
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = (holder, name, target);
            Err(JsError::NotInitialized)
        }
    }

    /// Forget a realm this runtime made (never the main one, never the
    /// current one). Objects of it that other realms still hold stay alive
    /// and usable, as any object does; nothing can be evaluated in it again.
    pub fn drop_realm(&mut self, realm: RealmId) -> bool {
        if realm == RealmId::MAIN || realm == self.current_realm {
            return false;
        }
        #[cfg(feature = "boa")]
        if let Some(slot) = self.realms.get_mut(realm.0) {
            self.blobs.borrow_mut().drop_realm(realm.0);
            // Its WebAssembly store, and the JS imports it held, with it.
            self.wasm.remove(&realm.0);
            if let Some(host) = self.realm_hosts.get_mut(realm.0) {
                *host = None;
            }
            // Its compiled host scripts, which hold it.
            self.host_fns.remove(&realm.0);
            let dropped = slot.take();
            self.diag.drop_realm(realm.0);
            if let Some(gone) = &dropped {
                self.rejections.drop_realm(gone);
                // Its document's module map goes with it (FRAME-MODULE-MAP).
                self.modules.forget_realm(realm.0, gone);
            }
            return dropped.is_some();
        }
        false
    }

    /// Get the runtime configuration.
    pub fn config(&self) -> &JsRuntimeConfig {
        &self.config
    }

    /// Set the microtask job iteration limit per `run_jobs` turn.
    pub fn set_max_job_iterations(&mut self, limit: u64) {
        self.config.max_job_iterations = limit;
        #[cfg(feature = "boa")]
        self.executor.set_max_job_iterations(limit);
    }

    /// Set the timeout for job execution.
    pub fn set_job_timeout(&mut self, timeout: Option<Duration>) {
        self.config.timeout = timeout;
        #[cfg(feature = "boa")]
        self.executor.set_timeout(timeout);
    }

    /// Run all currently pending jobs (microtasks and async completions).
    pub fn run_jobs(&mut self) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            handle::release_collected();
            let _job = DiagJob::enter("microtask");
            let result = self.context.run_jobs();
            self.consume_interrupt();
            self.notify_rejections();
            result.map_err(|e| JsError::ExecutionError(e.to_string()))
        }
        #[cfg(not(feature = "boa"))]
        {
            Ok(())
        }
    }

    /// Set the console output handler. From now on each console call also
    /// notes where it was called from (one walk of the call stack per call).
    pub fn set_console_handler(&mut self, handler: ConsoleHandler) {
        self.console_handler = Some(Arc::new(handler));
        #[cfg(feature = "boa")]
        self.diag.console_capturing.set(true);
        self.rebuild_console_live();
    }

    /// Also hand each console call to `handler` as its shape line: each
    /// argument's type, and a string's length (see `describe::redacted_text`),
    /// whatever [`set_console_redaction`](Self::set_console_redaction) says.
    /// For an embedder whose console handler keeps the page's text for one
    /// reader and must give another reader none of it. Called after the
    /// console handler, for the same call, and only while one is set.
    pub fn set_console_shape_handler(&mut self, handler: ConsoleHandler) {
        self.console_shape_handler = Some(Arc::new(handler));
        #[cfg(feature = "boa")]
        self.diag.console_shapes.set(true);
        self.rebuild_console_live();
    }

    /// Hand each console call to the handlers as it is made, while `live`
    /// says so (asked once per call), instead of at the next flush: an
    /// embedder whose reader must see the console of a script that is
    /// still running (T6d). Calls held from before go first, so each call
    /// is handed over once and in order. Past 200 hand-overs in one second
    /// the calls are held as before (a hand-over also carries what was
    /// held, so this caps hand-overs, not calls), and a line saying how
    /// many were dropped comes ahead of the next ones handed over. Calls
    /// go to the handlers set at the time of the call, whichever order
    /// they were set in. `None`: flushes only.
    pub fn set_console_live(&mut self, live: Option<ConsoleLive>) {
        self.console_live = live.map(Arc::new);
        self.rebuild_console_live();
    }

    fn rebuild_console_live(&mut self) {
        #[cfg(feature = "boa")]
        {
            let delivery = self.console_live.clone().zip(self.console_handler.clone()).map(|(on, handler)| {
                diag::LiveConsole { on, handler, shapes: self.console_shape_handler.clone() }
            });
            *self.diag.console_live.borrow_mut() = delivery.map(std::rc::Rc::new);
        }
        #[cfg(not(feature = "boa"))]
        let _ = &self.console_live;
    }

    /// Keep the number of console calls held for the next flush in
    /// `counter`, which any thread may read: past the live rate cap a
    /// running script's calls wait for its end, and a script that hangs
    /// after a hot loop never gets there (T6d review). `None`: not kept.
    pub fn set_console_held_counter(&mut self, counter: Option<Arc<std::sync::atomic::AtomicUsize>>) {
        #[cfg(feature = "boa")]
        {
            if let Some(counter) = &counter {
                counter.store(self.diag.console_held_now(), std::sync::atomic::Ordering::Relaxed);
            }
            *self.diag.console_held.borrow_mut() = counter;
        }
        #[cfg(not(feature = "boa"))]
        let _ = counter;
    }

    /// Hand the handler each console argument's type, and a string's length,
    /// instead of its text (see `describe::redacted_text`): for an embedder
    /// that records console calls where page text must not go. Off by
    /// default. The flag lives here, in Rust: no page script can change it.
    pub fn set_console_redaction(&mut self, on: bool) {
        #[cfg(feature = "boa")]
        self.diag.console_redacted.set(on);
        #[cfg(not(feature = "boa"))]
        let _ = on;
    }

    /// Describe page errors for [`take_error_reports`](Self::take_error_reports):
    /// uncaught exceptions, those the embedder's scripts report, and
    /// promises rejected with no handler. Off by default. `keep_text` keeps
    /// each message's text, which carries whatever the page put in it
    /// (cookies, form values, tokens): never for a log that will be shared.
    pub fn set_error_reports(&mut self, on: bool, keep_text: bool) {
        #[cfg(feature = "boa")]
        {
            self.diag.on.set(on);
            self.diag.keep_text.set(keep_text);
            self.rejections.tracking.set(on);
        }
        #[cfg(not(feature = "boa"))]
        let _ = (on, keep_text);
    }

    /// Announce promise rejections to the embedder's scripts, for the
    /// page's `unhandledrejection` and `rejectionhandled` events. Off by
    /// default. On: when a turn of page script ends (a script, a kept call,
    /// a host turn, [`run_jobs`](Self::run_jobs)) and its microtasks have
    /// run, each promise rejected with no handler is handed to the host
    /// object's `fireRejection` of the realm whose code rejected it, as
    /// `("unhandledrejection", promise, reason)`, oldest first, with a
    /// microtask drain after each; `false` back means a listener canceled
    /// the event, and that rejection is then left out of the error reports.
    /// A promise announced this way that gets a handler later is handed
    /// over once more, as `("rejectionhandled", promise, reason)`, at the
    /// end of the turn the handler was added in. A realm with no
    /// `fireRejection` has no events: its rejections are reported as before.
    /// When a turn's end leaves rejections unannounced, the host object's
    /// `wakeSoon` is called (no arguments) to ask for another turn.
    pub fn set_rejection_events(&mut self, on: bool) {
        #[cfg(feature = "boa")]
        self.rejections.events.set(on);
        #[cfg(not(feature = "boa"))]
        let _ = on;
    }

    /// Announce uncaught exceptions to the embedder's scripts, for the
    /// page's `error` event (HTML "report an exception"). Off by default.
    /// On: an exception a page script ends with
    /// ([`evaluate_script_named`](Self::evaluate_script_named), a module),
    /// or one the embedder's scripts hand to the host object's
    /// `reportError` (a listener's, a timer's), is first handed to the host
    /// object's `fireError` of the realm it happened in, as
    /// `(value, text, path, line, column)`. `false` back means a listener
    /// canceled the event, and that exception is then left out of the error
    /// reports. An exception thrown during the hand-over is reported and
    /// not handed over; nothing is handed over after the watchdog stopped
    /// the turn. A realm with no `fireError` has no event.
    pub fn set_error_events(&mut self, on: bool) {
        #[cfg(feature = "boa")]
        self.diag.error_events.set(on);
        #[cfg(not(feature = "boa"))]
        let _ = on;
    }

    /// Say what the page script evaluated as `name`
    /// ([`evaluate_script_named`](Self::evaluate_script_named), a module's
    /// URL) is, for the realm entered: the script at `url`, and whether its
    /// errors are reported to the page without detail (`muted`, HTML's
    /// "muted errors": a script of another origin). An announced exception
    /// ([`set_error_events`](Self::set_error_events)) names `url` as its
    /// file; one thrown by a `muted` script, or by a script never
    /// registered, is announced as "Script error." with no file, position
    /// or value. The script's code carries that from when it is compiled,
    /// and code it makes at run time carries it too: what an event says is
    /// decided by the code that was running where the error was thrown.
    /// At most 4096 scripts are kept; past that a script is an
    /// unregistered one.
    pub fn register_script(&mut self, name: &str, url: &str, muted: bool) {
        #[cfg(feature = "boa")]
        self.diag.register_script(self.current_realm.0, name, url, muted);
        #[cfg(not(feature = "boa"))]
        let _ = (name, url, muted);
    }

    /// The URL of the document in the realm entered: the file an announced
    /// exception names when it was thrown by code with no script of its
    /// own (`eval` code, a handler attribute).
    pub fn set_document_url(&mut self, url: &str) {
        #[cfg(feature = "boa")]
        self.diag.set_document_url(self.current_realm.0, url);
        #[cfg(not(feature = "boa"))]
        let _ = url;
    }

    /// A page script or module ended with `error`: announce it
    /// ([`set_error_events`](Self::set_error_events)), then report it
    /// unless a listener canceled the event.
    #[cfg(feature = "boa")]
    ///
    /// What the page is told is decided by the code that was running where
    /// the error was thrown (the flag its code block was compiled with).
    /// An error the VM never raised (a script that does not parse) is its
    /// script's: `evaluated`, as registered. With neither, no detail.
    pub(crate) fn uncaught_error(&mut self, error: &boa_engine::JsError, announce: bool, evaluated: Option<&str>) {
        let unraised = evaluated.map(|name| self.diag.compiles_withheld(name, self.current_realm.0));
        self.uncaught_error_or(error, announce, unraised);
    }

    /// [`uncaught_error`](Self::uncaught_error), with the answer for an
    /// error the VM never raised given outright.
    ///
    /// With no answer at all (no page script threw it, and it is no page
    /// script's own failure) the error is the host's: reported, with no
    /// event at the page.
    pub(crate) fn uncaught_error_or(&mut self, error: &boa_engine::JsError, announce: bool, unraised: Option<bool>) {
        let events = announce && self.diag.error_events.get() && !self.deadline.hit.get();
        if !events && !self.diag.on.get() {
            return;
        }
        let report = self.diag.describe_error(error, &mut self.context);
        if events {
            let value = match error.as_opaque() {
                Some(value) => Some(value.clone()),
                None => error.clone().into_opaque(&mut self.context).ok(),
            };
            if let Some(value) = value {
                let host = self.entered_host();
                self.context.reset_recursion_max();
                self.diag.realm.set(self.current_realm.0);
                let canceled = match error.detail_withheld().or(unraised) {
                    Some(withheld) => self.diag.announce(&host, &value, &report, withheld, &mut self.context),
                    None => false,
                };
                self.consume_interrupt();
                let _ = self.context.run_jobs();
                self.consume_interrupt();
                // What the listeners rejected is announced in this turn too.
                self.notify_rejections();
                if canceled {
                    // Still described for the embedder, with the mark.
                    if self.diag.on.get() {
                        self.diag.push(ErrorReport { canceled: true, ..report });
                    }
                    return;
                }
            }
        }
        if self.diag.on.get() {
            self.diag.push(report);
        }
    }

    /// HTML "notify about rejected promises", at the end of a turn's
    /// microtasks. Everything pending at that point is announced, oldest
    /// first, however many: that is one round. What the listeners rejected
    /// meanwhile is the next round, and so on; a browser runs each round as
    /// a task of its own, here they follow in the same turn, up to
    /// [`MAX_REJECTION_ROUNDS`] of them. A `rejectionhandled` that is owed
    /// goes ahead of the next event.
    ///
    /// When the rounds run out (a listener that rejects again every time),
    /// or the watchdog stops the turn in a listener, the rest stay pending
    /// and the embedder's scripts are asked for another turn at once (the
    /// host object's `wakeSoon`), so they are announced promptly and none is
    /// dropped. Nothing is announced after a turn the watchdog had already
    /// stopped: those wait for the next turn's end.
    #[cfg(feature = "boa")]
    fn notify_rejections(&mut self) {
        if !self.rejections.events.get() || self.announcing_rejections || !self.rejections.has_news() {
            return;
        }
        if self.deadline.hit.get() || matches!(self.realms.get(self.current_realm.0), Some(None)) {
            return;
        }
        self.announcing_rejections = true;
        let mut left_in_round = self.rejections.pending_len();
        let mut rounds = 1;
        loop {
            if self.deadline.hit.get() {
                break;
            }
            if let Some((promise, realm)) = self.rejections.next_handled() {
                if let Some(reason) = rejections::reason_of(&promise) {
                    self.fire_rejection("rejectionhandled", &promise, &reason, &realm);
                }
                continue;
            }
            if left_in_round == 0 {
                left_in_round = self.rejections.pending_len();
                if left_in_round == 0 || rounds >= MAX_REJECTION_ROUNDS {
                    break;
                }
                rounds += 1;
            }
            let Some((promise, realm)) = self.rejections.next_pending() else {
                break;
            };
            left_in_round -= 1;
            // Settled otherwise since (not a promise any more, in theory): nothing to say.
            let Some(reason) = rejections::reason_of(&promise) else {
                continue;
            };
            self.rejections.begin_dispatch(&promise);
            let canceled = self.fire_rejection("unhandledrejection", &promise, &reason, &realm);
            self.rejections.end_dispatch((promise, realm), reason, canceled);
        }
        if self.rejections.has_news() {
            self.wake_soon();
        }
        self.announcing_rejections = false;
    }

    /// Ask the embedder's scripts for another turn at once: the entered
    /// realm's `wakeSoon`, when it has one. Runs no page code.
    #[cfg(feature = "boa")]
    fn wake_soon(&mut self) {
        use boa_engine::{js_string, JsValue as BoaValue};
        let host = self.entered_host();
        let wake = host.get(js_string!("wakeSoon"), &mut self.context).ok();
        if let Some(wake) = wake.as_ref().and_then(|f| f.as_callable()) {
            let _ = wake.call(&BoaValue::undefined(), &[], &mut self.context);
        }
    }

    /// Hand one rejection to `realm`'s `fireRejection` and run the
    /// microtasks its listeners queued. Whether a listener canceled the
    /// event. A realm that is gone, or has no such function, has no event.
    #[cfg(feature = "boa")]
    fn fire_rejection(
        &mut self,
        kind: &str,
        promise: &boa_engine::JsObject,
        reason: &boa_engine::JsValue,
        realm: &boa_engine::realm::Realm,
    ) -> bool {
        use boa_engine::{js_string, JsString, JsValue as BoaValue};
        let Some(index) = self.realms.iter().position(|r| r.as_ref() == Some(realm)) else {
            return false;
        };
        let outer = self.enter_realm(RealmId(index));
        // A rejection made by a script whose errors are reported without
        // detail fires no event (HTML HostPromiseRejectionTracker, the
        // script's muted errors): the reason is not the page's to read.
        // Decided by the code that rejected it (the promise keeps its
        // flag). A rejection no page script made is the host's: not
        // announced to the page, and so always reported.
        let withheld = promise
            .downcast_ref::<boa_engine::builtins::promise::Promise>()
            .and_then(|promise| promise.rejection_detail_withheld())
            .unwrap_or(true);
        if withheld {
            self.enter_realm(outer);
            return false;
        }
        let host = self.entered_host();
        let fire = host.get(js_string!("fireRejection"), &mut self.context).ok();
        let mut canceled = false;
        if let Some(fire) = fire.as_ref().and_then(|f| f.as_callable()) {
            self.context.reset_recursion_max();
            let args = [BoaValue::from(JsString::from(kind)), BoaValue::from(promise.clone()), reason.clone()];
            let result = fire.call(&BoaValue::undefined(), &args, &mut self.context);
            self.consume_interrupt();
            let _ = self.context.run_jobs();
            self.consume_interrupt();
            canceled = matches!(result, Ok(value) if value.as_boolean() == Some(false));
        }
        self.enter_realm(outer);
        canceled
    }

    /// Keep the source of each named script and module so a later error can
    /// quote the text around its position. Off by default, and turning it
    /// off drops whatever was kept. The page cannot see this.
    pub fn set_capture_script_sources(&mut self, on: bool) {
        self.sources.set_enabled(on);
    }

    /// The source last evaluated as `path`, when capture is on.
    pub fn script_source(&self, path: &str) -> Option<String> {
        self.sources.get(path)
    }

    /// The page errors since the last call (with reports on), oldest first:
    /// exceptions, then modules that threw after a top-level `await`, then
    /// promises still rejected with no handler. Runs none of the page's
    /// code.
    pub fn take_error_reports(&mut self) -> Vec<ErrorReport> {
        #[cfg(feature = "boa")]
        {
            if !self.diag.on.get() {
                return Vec::new();
            }
            let mut reports = self.diag.take();
            for (module, reason) in self.take_late_module_rejections() {
                let mut report = self.diag.describe(&reason, None, false, &mut self.context);
                report.module = Some(module);
                reports.push(report);
            }
            let reasons = self.rejections.take();
            for (reason, canceled) in reasons {
                let report = self.diag.describe(&reason, None, true, &mut self.context);
                reports.push(ErrorReport { canceled, ..report });
            }
            reports
        }
        #[cfg(not(feature = "boa"))]
        {
            Vec::new()
        }
    }

    /// What listeners and timers threw since the last call (reported by
    /// the embedder's scripts through the host natives), as text:
    /// `TypeError: x is not a function`, a thrown object as
    /// `[object Object]` (see `describe::text`). Held for at most 1024.
    pub fn take_reported_errors(&mut self) -> Vec<String> {
        #[cfg(feature = "boa")]
        {
            self.diag.take_reported_texts()
        }
        #[cfg(not(feature = "boa"))]
        {
            Vec::new()
        }
    }

    /// Unimplemented members the embedder's scripts reported page script
    /// reaching (`__rk.unsupported(interface, member)`) since the last call:
    /// `(interface, member, times, first caller's position)`. At most 64
    /// members are held.
    pub fn take_unsupported(&mut self) -> Vec<(String, String, u64, Option<ScriptPosition>)> {
        #[cfg(feature = "boa")]
        {
            self.diag.take_unsupported()
        }
        #[cfg(not(feature = "boa"))]
        {
            Vec::new()
        }
    }

    /// Evaluate one of the embedder's own scripts (never page script) as
    /// the body of a function whose parameter `__rk` is the host object:
    /// `__rk.reportError(e)` reports what a listener or timer threw,
    /// `__rk.unsupported(interface, member)` an unimplemented member. The
    /// object is reachable only from the closures such a script builds, so
    /// page script cannot report, forge or read through it.
    /// BINDINGS-PARSE-ONCE: embedder sources this runtime has parsed from source text so far
    /// (`evaluate_with_host`, `evaluate_script`): what a realm build costs in parsing.
    pub fn embedder_parses(&self) -> u64 {
        self.embedder_parses
    }

    /// Every parse this runtime's context has begun, through any entry point (`parse-count` patch):
    /// the sound count that `embedder_parses` is the install-path part of. A difference of two reads
    /// is what ran between them.
    pub fn total_parses(&self) -> u64 {
        #[cfg(feature = "boa")]
        {
            u64::from(self.context.parses_begun())
        }
        #[cfg(not(feature = "boa"))]
        {
            0
        }
    }

    /// BINDINGS-PARSE-ONCE: distinct sources this runtime's context keeps parsed for its life.
    pub fn kept_parses(&self) -> usize {
        #[cfg(feature = "boa")]
        {
            self.context.shared_script_count()
        }
        #[cfg(not(feature = "boa"))]
        {
            0
        }
    }

    pub fn evaluate_with_host(&mut self, source: &str) -> Result<JsValue, JsError> {
        self.call_with_host(source, &[], false, false)
    }

    /// [`evaluate_with_host`](Self::evaluate_with_host) for one of the bindings' own install
    /// scripts, the same text in every realm (BINDINGS-PARSE-ONCE): parsed once per runtime and
    /// kept for its life, each realm analysing and compiling its own copy. Only a `'static` text,
    /// so a source built per call (a host turn's arguments) cannot be kept by mistake. The text must
    /// also be the same in every realm: a leaked or `OnceLock`-built string that differs per realm
    /// would be kept once per variant, for the runtime's life.
    pub fn install_with_host(&mut self, source: &'static str) -> Result<JsValue, JsError> {
        self.call_with_host(source, &[], false, true)
    }

    /// Give the host object of the realm entered these names as own
    /// properties (`undefined` until an embedder's script fills one in),
    /// before any script runs in it: what the embedder probes
    /// (`__rk.net ? ... : ...`) is then always an own property. A name the
    /// host already has is left alone.
    pub fn reserve_host_slots(&mut self, names: &[&str]) -> Result<(), JsError> {
        self.realm_gone()?;
        #[cfg(feature = "boa")]
        {
            let host = self.entered_host();
            self.reserve_slots(&host, names)
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = names;
            Err(JsError::NotInitialized)
        }
    }

    /// [`reserve_host_slots`](Self::reserve_host_slots) for the object
    /// every realm's host object holds as `shared`: each name is an own
    /// property of it from now on. A name it already has (a later realm
    /// reserving again) is left alone.
    pub fn reserve_shared_slots(&mut self, names: &[&str]) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            let shared = self
                .host
                .get(boa_engine::js_string!("shared"), &mut self.context)
                .map_err(|e| JsError::ExecutionError(e.to_string()))?;
            let Some(shared) = shared.as_object() else {
                return Err(JsError::ExecutionError("no shared state".into()));
            };
            self.reserve_slots(&shared.clone(), names)
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = names;
            Err(JsError::NotInitialized)
        }
    }

    /// The host object of the realm entered.
    #[cfg(feature = "boa")]
    fn entered_host(&self) -> boa_engine::JsObject {
        self.realm_hosts.get(self.current_realm.0).cloned().flatten().unwrap_or_else(|| self.host.clone())
    }

    #[cfg(feature = "boa")]
    fn reserve_slots(&mut self, object: &boa_engine::JsObject, names: &[&str]) -> Result<(), JsError> {
        use boa_engine::{property::PropertyDescriptor, JsString};
        for name in names {
            let key = JsString::from(*name);
            let owned = object
                .has_own_property(key.clone(), &mut self.context)
                .map_err(|e| JsError::ExecutionError(e.to_string()))?;
            if owned {
                continue;
            }
            let slot = PropertyDescriptor::builder()
                .value(boa_engine::JsValue::undefined())
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build();
            object
                .define_property_or_throw(key, slot, &mut self.context)
                .map_err(|e| JsError::ExecutionError(e.to_string()))?;
        }
        Ok(())
    }

    /// Run a function body that holds the host object (`__rk`, as
    /// [`evaluate_with_host`](Self::evaluate_with_host)) as a turn of page
    /// script: for the engine's own dispatches (a key, typed text), in
    /// which the page's listeners run. What `evaluate` does around page
    /// script is done here too: the deadline stop is consumed, a job-queue
    /// limit or timeout fails the turn, and an error is reported.
    ///
    /// `args` are strings the body reads as `__a[0]`, `__a[1]`, ...: text
    /// that must not be written into the source (what the user typed),
    /// which is compiled, may be quoted in an error and may be captured
    /// for a log.
    pub fn evaluate_host_turn(&mut self, source: &str, args: &[&str]) -> Result<JsValue, JsError> {
        self.call_with_host(source, args, true, false)
    }

    /// The function `wrapped` (a function expression of one of the
    /// embedder's own scripts) evaluates to in the realm entered: compiled
    /// the first time, then the same function (`host_fns`).
    #[cfg(feature = "boa")]
    fn host_function(&mut self, wrapped: String, path: Option<&std::path::Path>) -> Result<boa_engine::JsObject, JsError> {
        if let Some(function) = self.host_fns.get(&self.current_realm.0).and_then(|fns| fns.get(wrapped.as_str())) {
            return Ok(function.clone());
        }
        let source = boa_engine::Source::from_bytes(wrapped.as_bytes());
        let value = match path {
            Some(path) => self.context.eval(source.with_path(path)),
            None => self.context.eval(source),
        }
        .map_err(|e| JsError::ExecutionError(e.to_string()))?;
        let function = value
            .as_object()
            .filter(|f| f.is_callable())
            .ok_or_else(|| JsError::ExecutionError("host script is not a function".into()))?;
        let fns = self.host_fns.entry(self.current_realm.0).or_default();
        if fns.len() >= HOST_FN_CAP {
            fns.clear();
        }
        fns.insert(wrapped.into_boxed_str(), function.clone());
        Ok(function)
    }

    /// One of the bindings' own install scripts (BINDINGS-PARSE-ONCE): parsed once per context
    /// and given a compiled copy per realm. Not kept in `host_fns`: each realm installs it once.
    /// Only for the fixed install-time sources; host turns and every other script go through
    /// [`Self::host_function`] (the per-realm cache), so there is one mechanism for each kind.
    #[cfg(feature = "boa")]
    fn install_function(&mut self, wrapped: String) -> Result<boa_engine::JsObject, JsError> {
        let embedder_path = std::path::Path::new(diag::EMBEDDER_PATH);
        let value = boa_engine::Script::parse_shared(&wrapped, embedder_path, &mut self.context)
            .and_then(|(script, parsed)| {
                if parsed {
                    self.embedder_parses += 1;
                }
                script.evaluate(&mut self.context)
            })
            .map_err(|e| JsError::ExecutionError(e.to_string()))?;
        value
            .as_object()
            .filter(|f| f.is_callable())
            .ok_or_else(|| JsError::ExecutionError("host script is not a function".into()))
    }

    /// `install`: one of the bindings' own install scripts (`install_with_host`), parsed once per
    /// runtime; any other source goes through the per-realm function cache.
    fn call_with_host(&mut self, source: &str, args: &[&str], turn: bool, install: bool) -> Result<JsValue, JsError> {
        self.realm_gone()?;
        #[cfg(feature = "boa")]
        handle::release_collected();
        if let Some(tap) = self.source_tap.as_ref() {
            tap(source);
        }
        #[cfg(feature = "boa")]
        {
            let wrapped = format!("(function (__rk, __a, __realm) {{\n{source}\n}})");
            // BINDINGS-PARSE-ONCE: the install scripts are parsed once per context; everything
            // else (a host turn carries its arguments in `__a`, the source repeats) is the
            // per-realm function cache's.
            let function = if install {
                self.install_function(wrapped)?
            } else {
                self.host_function(wrapped, Some(std::path::Path::new(diag::EMBEDDER_PATH)))?
            };
            let host = self.entered_host();
            let host = boa_engine::JsValue::from(host);
            let strings = boa_engine::object::builtins::JsArray::from_iter(
                args.iter().map(|a| boa_engine::JsValue::from(boa_engine::JsString::from(*a))),
                &mut self.context,
            );
            if turn {
                self.context.reset_recursion_max();
            }
            // `__realm`: the realm the script is installed in, for the
            // natives that act for one document (the blob store).
            let realm = boa_engine::JsValue::from(self.current_realm.0 as f64);
            let result = function.call(&boa_engine::JsValue::undefined(), &[host, strings.into(), realm], &mut self.context);
            if turn {
                self.consume_interrupt();
            }
            let job_result = self.context.run_jobs();
            if turn {
                self.consume_interrupt();
                self.notify_rejections();
            }
            self.flush_console_logs();
            match result {
                Ok(value) => {
                    if let (true, Err(job_err)) = (turn, job_result) {
                        // As `evaluate`: only a runtime limit or a job-queue
                        // limit or timeout fails a turn whose own value completed.
                        let msg = job_err.to_string();
                        if job_error_fails_the_script(&job_err) {
                            if self.diag.on.get() {
                                let report = self.diag.describe_error(&job_err, &mut self.context);
                                self.diag.push(report);
                            }
                            return Err(JsError::ExecutionError(msg));
                        }
                    }
                    Ok(self.convert_boa_value(&value))
                }
                Err(err) => {
                    if turn && self.diag.on.get() {
                        let report = self.diag.describe_error(&err, &mut self.context);
                        self.diag.push(report);
                    }
                    Err(JsError::ExecutionError(describe::error_text(&err, &mut self.context)))
                }
            }
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = (source, args, turn);
            Err(JsError::NotInitialized)
        }
    }

    /// Set up console API: `console.log`, `info`, `warn`, `error` and
    /// `debug` are native functions, and so is every other member of the
    /// Console namespace ([`diag::Diagnostics::console_member`]). Without a handler a call does nothing;
    /// with one its line is built at the call (no page code runs) and queued
    /// in Rust with the caller's position. Nothing on `console` or anywhere
    /// else page script can reach turns redaction off or adds to the queue.
    fn setup_console(&mut self) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::{js_string, object::ObjectInitializer, property::Attribute, NativeFunction};
            let mut console = ObjectInitializer::new(&mut self.context);
            for (name, level) in [
                ("log", LogLevel::Log),
                ("info", LogLevel::Info),
                ("warn", LogLevel::Warn),
                ("error", LogLevel::Error),
                ("debug", LogLevel::Debug),
            ] {
                let diag = self.diag.clone();
                // SAFETY: the closure holds an `Rc<Diagnostics>`, whose only
                // GC handle (the stack getter) stays rooted while it lives.
                let method = unsafe {
                    NativeFunction::from_closure(move |_this, args, context| {
                        diag.console_call(level, args, context);
                        Ok(boa_engine::JsValue::undefined())
                    })
                };
                console.function(method, js_string!(name), 0);
            }
            for name in [
                "assert",
                "clear",
                "count",
                "countReset",
                "dir",
                "dirxml",
                "group",
                "groupCollapsed",
                "groupEnd",
                "table",
                "time",
                "timeEnd",
                "timeLog",
                "trace",
            ] {
                let diag = self.diag.clone();
                // SAFETY: as above.
                let method = unsafe {
                    NativeFunction::from_closure(move |_this, args, context| {
                        diag.console_member(name, args, context);
                        Ok(boa_engine::JsValue::undefined())
                    })
                };
                console.function(method, js_string!(name), 0);
            }
            let console = console.build();
            self.context
                .register_global_property(js_string!("console"), console, Attribute::WRITABLE | Attribute::CONFIGURABLE)
                .map_err(|e| JsError::ExecutionError(e.to_string()))?;
        }
        Ok(())
    }

    /// Install `WebAssembly` in the current realm (WASM W1,
    /// docs/design/WASM-W1.md). The bindings call it per realm when the
    /// engine's flag is on.
    pub fn enable_webassembly(&mut self) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            self.realm_gone()?;
            let realm = rustkit_wasm::WasmRealm::new();
            let natives = rustkit_wasm::natives(&mut self.context, &realm).map_err(|e| JsError::ExecutionError(e.to_string()))?;
            // The prelude runs through this runtime's own script path, with
            // the natives handed over on a key nothing else uses and removed
            // before the call returns.
            let key = boa_engine::js_string!("__rustkit_wasm_natives");
            let global = self.context.global_object();
            global
                .set(key.clone(), natives, false, &mut self.context)
                .map_err(|e| JsError::ExecutionError(e.to_string()))?;
            let installed = self.evaluate_script(&format!(
                "(function () {{ var n = globalThis.__rustkit_wasm_natives; delete globalThis.__rustkit_wasm_natives; ({})(n); }})()",
                rustkit_wasm::PRELUDE
            ));
            let _ = global.delete_property_or_throw(key, &mut self.context);
            installed?;
            self.wasm.insert(self.current_realm.0, realm);
            Ok(())
        }
        #[cfg(not(feature = "boa"))]
        Err(JsError::NotInitialized)
    }

    /// Evaluate JavaScript code as one of the embedder's own scripts: its
    /// frames are passed over in error reports and console positions (the
    /// page's own scripts go through
    /// [`evaluate_script_named`](Self::evaluate_script_named)).
    pub fn evaluate_script(&mut self, source: &str) -> Result<JsValue, JsError> {
        self.evaluate(source, None, false, false)
    }

    /// [`evaluate_script`](Self::evaluate_script) for one of the bindings' own install scripts
    /// (BINDINGS-PARSE-ONCE), as [`install_with_host`](Self::install_with_host): a fixed text, the same
    /// in every realm.
    pub fn install_script(&mut self, source: &'static str) -> Result<JsValue, JsError> {
        self.evaluate(source, None, false, true)
    }

    /// Evaluate JavaScript code as a script of the page's own with no name
    /// (a test's script that stands for a page's): unnamed, as
    /// [`evaluate_script`](Self::evaluate_script), so its frames are passed
    /// over in reports and its uncaught exception is not announced; but it
    /// is the document's code, not the embedder's: what it rejects is
    /// announced to the page, and an error raised for its calls is its own.
    pub fn evaluate_document_script(&mut self, source: &str) -> Result<JsValue, JsError> {
        self.evaluate(source, None, true, false)
    }

    /// Evaluate JavaScript code as the script `path`: error positions,
    /// stacks and console call sites name it. A `path` that does not parse
    /// as a URL (`inline#3`) leaves dynamic `import()` resolving against the
    /// document, as an unnamed script does.
    pub fn evaluate_script_named(&mut self, source: &str, path: &str) -> Result<JsValue, JsError> {
        self.evaluate(source, Some(path), false, false)
    }

    /// Hand every source this runtime evaluates from now on to `tap`, the
    /// embedder's own scripts included (`None` stops). For tests that pin
    /// what may never be written into script source, such as text the user
    /// typed; nothing else should hold on to what it is shown.
    #[doc(hidden)]
    pub fn tap_sources(&mut self, tap: Option<std::rc::Rc<dyn Fn(&str)>>) {
        self.source_tap = tap;
    }

    fn evaluate(&mut self, source: &str, path: Option<&str>, documents: bool, install: bool) -> Result<JsValue, JsError> {
        self.realm_gone()?;
        #[cfg(feature = "boa")]
        handle::release_collected();
        trace!(len = source.len(), "Evaluating script");
        if let Some(tap) = self.source_tap.as_ref() {
            tap(source);
        }

        #[cfg(feature = "boa")]
        {
            use boa_engine::Source;

            // Max frame depth is per script, including the microtask drain
            // below. The live counters are not touched: a stop already
            // unwinds them.
            self.context.reset_recursion_max();
            // The script's code is compiled carrying what was registered
            // for it (`register_script`); the embedder's own carries none.
            // Only while it is compiled: what runs later compiles its own.
            use boa_engine::vm::{ErrorDetail, ErrorDetailScope};
            let detail = match path {
                Some(path) if self.diag.compiles_withheld(path, self.current_realm.0) => ErrorDetail::Withheld,
                Some(_) => ErrorDetail::Full,
                None if documents => ErrorDetail::Full,
                None => ErrorDetail::Embedder,
            };
            if let Some(path) = path {
                self.diag.know_path(path);
                self.sources.remember(path, source);
            }
            let source_path = std::path::Path::new(path.unwrap_or(diag::EMBEDDER_PATH));
            // BINDINGS-PARSE-ONCE: only an install script (`install_script`) is kept parsed.
            let compiled = {
                let _detail = ErrorDetailScope::enter(detail);
                script_phase("parse", source.len(), || {
                    if install {
                        // BINDINGS-PARSE-ONCE, as in `call_with_host`.
                        boa_engine::Script::parse_shared(source, source_path, &mut self.context).map(|(script, parsed)| {
                            if parsed {
                                self.embedder_parses += 1;
                            }
                            script
                        })
                    } else {
                        boa_engine::Script::parse(Source::from_bytes(source).with_path(source_path), None, &mut self.context)
                    }
                }).and_then(|script| {
                    script_phase("compile", source.len(), || script.codeblock(&mut self.context)).map(|_| script)
                })
            };
            let result = compiled.and_then(|script| {
                script_phase("execute", source.len(), || script.evaluate(&mut self.context))
            });
            script_phase("settle", source.len(), || self.settle_evaluation(result, path))
        }

        #[cfg(not(feature = "boa"))]
        {
            let _ = path;
            Err(JsError::NotInitialized)
        }
    }

    /// What follows a script or a kept call: the interrupt state, the microtask drain, console output and
    /// the error report, then the value.
    #[cfg(feature = "boa")]
    /// `page`: the code was the page script of this name, whose uncaught exception is
    /// announced to the page ([`set_error_events`](Self::set_error_events)).
    fn settle_evaluation(&mut self, result: boa_engine::JsResult<boa_engine::JsValue>, page: Option<&str>) -> Result<JsValue, JsError> {
        self.consume_interrupt();
        // Promise reactions (`.then`, `await`) are jobs Boa queues but
        // does not run on its own; a page's async code never resumes
        // without this.
        let job_result = self.context.run_jobs();
        self.consume_interrupt();
        self.notify_rejections();

        match result {
            Ok(value) => {
                self.flush_console_logs();
                if let Err(job_err) = job_result {
                    let msg = job_err.to_string();
                    // Only promote a runtime limit or a job queue limit or timeout (runaway RangeError policy)
                    // to script failure; ordinary microtask rejections are handled by Promise rejection events
                    // and do not fail the synchronous script value that already completed successfully.
                    if job_error_fails_the_script(&job_err) {
                        if self.diag.on.get() {
                            let report = self.diag.describe_error(&job_err, &mut self.context);
                            self.diag.push(report);
                        }
                        return Err(JsError::ExecutionError(msg));
                    }
                }
                let js_value = self.convert_boa_value(&value);
                Ok(js_value)
            }
            Err(err) => {
                self.flush_console_logs();
                self.uncaught_error(&err, page.is_some(), page);
                let msg = describe::error_text(&err, &mut self.context);
                Err(JsError::ExecutionError(msg))
            }
        }
    }

    /// Evaluate `source`, which must give a function, and keep that function: the embedder calls it later
    /// by handle ([`Self::call_kept`]) instead of looking it up by name, so script that replaces or deletes
    /// the global it came from does not change what the embedder calls.
    pub fn keep_function(&mut self, source: &str) -> Result<KeptFunction, JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::Source;
            let value = match self
                .context
                .eval(Source::from_bytes(source).with_path(std::path::Path::new(diag::EMBEDDER_PATH)))
            {
                Ok(value) => value,
                Err(e) => return Err(JsError::ExecutionError(describe::error_text(&e, &mut self.context))),
            };
            let Some(function) = value.as_callable() else {
                return Err(JsError::ExecutionError(format!("{source} is not a function")));
            };
            self.kept.push(function.clone());
            Ok(KeptFunction { runtime: self.kept_owner, index: self.kept.len() - 1 })
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = source;
            Err(JsError::NotInitialized)
        }
    }

    /// Call a function kept with [`Self::keep_function`], with string, number, boolean or null arguments
    /// (anything else is passed as undefined). It runs as a script does: the microtask drain and the
    /// interrupt state after it, and an exception is an `Err`.
    pub fn call_kept(&mut self, function: KeptFunction, args: &[JsValue]) -> Result<JsValue, JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::{JsString, JsValue as BoaValue};
            if function.runtime != self.kept_owner {
                return Err(JsError::ExecutionError("a kept function from another runtime".into()));
            }
            let Some(callee) = self.kept.get(function.index).cloned() else {
                return Err(JsError::ExecutionError("no such kept function".into()));
            };
            let args: Vec<BoaValue> = args
                .iter()
                .map(|a| match a {
                    JsValue::String(s) => BoaValue::from(JsString::from(s.as_str())),
                    JsValue::Number(n) => BoaValue::from(*n),
                    JsValue::Boolean(b) => BoaValue::from(*b),
                    JsValue::Null => BoaValue::null(),
                    _ => BoaValue::undefined(),
                })
                .collect();
            self.context.reset_recursion_max();
            let result = callee.call(&BoaValue::undefined(), &args, &mut self.context);
            self.settle_evaluation(result, None)
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = (function, args);
            Err(JsError::NotInitialized)
        }
    }

    /// Bound how long any one loop may run: past `max_iterations` it throws
    /// an error the script cannot catch. Page scripts are untrusted, and
    /// Boa has no wall-clock interrupt, so this is what stops a
    /// `while (true) {}` from hanging the engine.
    pub fn set_loop_iteration_limit(&mut self, max_iterations: u64) {
        #[cfg(feature = "boa")]
        self.context
            .runtime_limits_mut()
            .set_loop_iteration_limit(max_iterations);
        #[cfg(not(feature = "boa"))]
        let _ = max_iterations;
    }

    /// Stop script that is still running at `at`: from then on every host
    /// function fails, before it does anything, with an error the script
    /// cannot catch, so the whole call stack unwinds to whoever started
    /// it. `None` lifts it. Boa has no wall-clock interrupt of its own and
    /// the loop limit counts loop statements only; a script inside nested
    /// `forEach` callbacks is stopped by this and by nothing else. Script
    /// that never calls the host is not stopped.
    pub fn set_execution_deadline(&mut self, at: Option<std::time::Instant>) {
        self.deadline.at.set(at);
        self.deadline.hit.set(false);
        self.deadline.late.set(None);
        clear_deadline_trip();
    }

    /// Whether the deadline has stopped a host call since it was last set
    /// or asked about, or the view's interrupt word stops the running turn
    /// (which stays true until the turn ends).
    pub fn take_deadline_hit(&mut self) -> bool {
        self.deadline.hit.replace(false) | self.deadline.interrupted()
    }

    /// Give this runtime its view's control block: from now on another
    /// thread can stop the running turn by its interrupt word, at the next
    /// call (host calls included) or loop back-edge, the vendored Boa's
    /// patch. `None` takes it away.
    pub fn set_view_control(&mut self, control: Option<Arc<control::ViewControl>>) {
        #[cfg(feature = "boa")]
        self.context
            .set_interrupt_word(control.as_ref().map(|c| c.word().clone()));
        DIAG_CONTROL.with(|slot| *slot.borrow_mut() = control.clone());
        *self.deadline.control.borrow_mut() = control;
    }

    /// Open a turn on `stamp` for this runtime's view, with `budget` before
    /// the watchdog stops it, and return its id. Without a view control
    /// nothing is published and the id is 0. Every `begin_turn` is paired
    /// with an [`JsRuntime::end_turn`] on the same stamp.
    pub fn begin_turn(&mut self, stamp: &Arc<control::ThreadStamp>, budget: Duration) -> u64 {
        let Some(control) = self.deadline.control.borrow().clone() else {
            return 0;
        };
        let turn = stamp.begin_turn(&control, budget);
        *self.deadline.stamp.borrow_mut() = Some(stamp.clone());
        DIAG_STAMP.with(|slot| *slot.borrow_mut() = Some(stamp.clone()));
        self.deadline.graced.set(false);
        self.set_turn(turn);
        turn
    }

    /// Close what [`JsRuntime::begin_turn`] opened.
    pub fn end_turn(&mut self, stamp: &control::ThreadStamp) {
        // HIWAVE PATCH (regex-input-copy): the engine keeps a copy of the last long Latin-1 regexp
        // input, with the string, between matches; it must not pin the page's string past the turn.
        boa_engine::builtins::regexp::release_kept_input();
        if self.deadline.control.borrow().is_none() {
            return;
        }
        stamp.end_turn();
        let open = stamp.current_turn();
        if open == 0 {
            *self.deadline.stamp.borrow_mut() = None;
            DIAG_STAMP.with(|slot| *slot.borrow_mut() = None);
        }
        self.set_turn(open);
    }

    /// The turn the interrupt word is compared with.
    fn set_turn(&mut self, turn: u64) {
        self.deadline.turn.set(turn);
        self.arm(turn != 0);
    }

    /// The job cap a microtask drain may run to while a watchdog turn is open (H19c): the
    /// interrupt, which Boa reads at every call, bounds the time, so the cap can be higher than
    /// the config's. Outside an open turn (no watchdog, e.g. a chrome IPC evaluation) the
    /// config's cap holds. 0 turns the raise off.
    pub fn set_armed_max_job_iterations(&mut self, limit: u64) {
        self.armed_job_cap = limit;
        let armed = self.deadline.armed.get();
        self.apply_job_cap(armed);
    }

    fn apply_job_cap(&mut self, armed: bool) {
        #[cfg(feature = "boa")]
        {
            let cap = if armed {
                self.config.max_job_iterations.max(self.armed_job_cap)
            } else {
                self.config.max_job_iterations
            };
            self.executor.set_max_job_iterations(cap);
        }
        #[cfg(not(feature = "boa"))]
        let _ = armed;
    }

    /// Whether Boa stops the running turn by the word (`ALL` it always does).
    fn arm(&mut self, armed: bool) {
        self.deadline.armed.set(armed);
        self.apply_job_cap(armed);
        #[cfg(feature = "boa")]
        self.context
            .set_interrupt_turn(if armed { self.deadline.turn.get() } else { 0 });
    }

    /// Called each time script returns to Rust. The first time a turn's
    /// script has been stopped (by the word, or by the deadline's host-call
    /// refusal, which the watchdog's word then follows by a moment), the
    /// rest of the turn moves to a grace turn of
    /// [`STOP_GRACE`](control::STOP_GRACE): the stop has ended the script
    /// that ran too long, and what the turn's finished script queued (an
    /// XHR's `send` registers its request in a promise reaction) still runs,
    /// as it did before the word existed. The watchdog stops the grace turn
    /// too. That stop runs the `finally` blocks it unwinds through for a
    /// stop grace of its own (the state of the first stop is cleared here),
    /// so a turn runs at most its budget and three stop graces: the first
    /// stop's `finally` blocks, the grace turn, and its stop's `finally`
    /// blocks. `take_deadline_hit` reports the stop.
    #[cfg(feature = "boa")]
    pub(crate) fn consume_interrupt(&mut self) {
        // The stop that ended in this script, `finally` blocks and all, is
        // over: the next is a stop of its own.
        self.context.end_stop_unwind();
        if !self.deadline.armed.get() || self.deadline.graced.get() {
            return;
        }
        if !(self.deadline.interrupted() || self.deadline.hit.get()) {
            return;
        }
        self.deadline.hit.set(true);
        self.deadline.graced.set(true);
        // The grace turn is a new id, so the interrupt word still names the
        // stopped turn and the opcode check stays quiet. The host deadline
        // is a separate clock and is already in the past: a reaction's first
        // host call then throws uncatchable `LoopIteration`, which the await
        // path reports as "async function was interrupted". Move the deadline
        // with the grace turn.
        self.deadline
            .at
            .set(Some(std::time::Instant::now() + control::STOP_GRACE));
        let control = self.deadline.control.borrow().clone();
        let stamp = self.deadline.stamp.borrow().clone();
        if let (Some(control), Some(stamp)) = (control, stamp) {
            stamp.end_turn();
            let grace = stamp.begin_turn(&control, control::STOP_GRACE);
            self.set_turn(grace);
        }
    }

    /// [`evaluate_bookkeeping`](Self::evaluate_bookkeeping) for what the
    /// embedder's scripts keep on the host object: `body` is a function
    /// body whose `__rk` is the host object (`return __rk.now();`). The
    /// same rules: the interrupt word does not stop it, no promise jobs
    /// run, and it must call none of the page's functions.
    pub fn evaluate_host_bookkeeping(&mut self, body: &str) -> Result<JsValue, JsError> {
        self.realm_gone()?;
        #[cfg(feature = "boa")]
        handle::release_collected();
        #[cfg(feature = "boa")]
        {
            let armed = self.deadline.armed.get();
            self.arm(false);
            let wrapped = format!("(function (__rk) {{\n{body}\n}})");
            let function = match self.host_function(wrapped, None) {
                Ok(function) => function,
                Err(err) => {
                    self.arm(armed);
                    return Err(err);
                }
            };
            // The host object of the realm entered: each document of a
            // frame tree keeps its own entry points.
            let host = self.entered_host();
            let host = boa_engine::JsValue::from(host);
            let result = function.call(&boa_engine::JsValue::undefined(), &[host], &mut self.context);
            self.arm(armed);
            match result {
                Ok(value) => Ok(self.convert_boa_value(&value)),
                Err(err) => Err(JsError::ExecutionError(err.to_string())),
            }
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = body;
            Err(JsError::NotInitialized)
        }
    }

    /// Evaluate the embedder's own bookkeeping script (reading a queue or a
    /// table the page's script filled), which the interrupt word never
    /// stops: a stop landing in it would lose what it reads, such as the
    /// requests a stopped turn's callbacks made. Only for short script that
    /// calls none of the page's functions. Runs no promise jobs (they are
    /// the page's, and run at the next evaluation); [`ALL`](control::ALL)
    /// still stops it.
    pub fn evaluate_bookkeeping(&mut self, source: &str) -> Result<JsValue, JsError> {
        self.realm_gone()?;
        #[cfg(feature = "boa")]
        {
            let armed = self.deadline.armed.get();
            self.arm(false);
            let result = self.context.eval(boa_engine::Source::from_bytes(source));
            self.arm(armed);
            match result {
                Ok(value) => Ok(self.convert_boa_value(&value)),
                Err(err) => Err(JsError::ExecutionError(err.to_string())),
            }
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = source;
            Err(JsError::NotInitialized)
        }
    }

    /// How long after the deadline the host call that stopped script came,
    /// once per stop. Script is only stopped where it calls the host, so
    /// this is the time it ran on past its budget.
    pub fn take_deadline_overrun(&mut self) -> Option<std::time::Duration> {
        self.deadline.late.take()
    }

    /// Hand the console calls made since the last flush to the handler
    /// now (module evaluation and job runs do not end in an
    /// `evaluate_script`, which flushes).
    pub fn flush_console(&mut self) {
        self.flush_console_logs();
    }

    /// Flush console logs and call handler.
    fn flush_console_logs(&mut self) {
        let Some(handler) = self.console_handler.clone() else {
            return;
        };

        #[cfg(feature = "boa")]
        {
            let (dropped, logs, capped) = self.diag.take_console_counted();
            diag::deliver_console(&handler, self.console_shape_handler.as_ref(), dropped, logs, capped);
        }

        #[cfg(not(feature = "boa"))]
        {
            let _ = handler;
        }
    }

    /// Set only the host re-entry cap. The frame cap and the operand-stack
    /// cap are left as they are.
    pub fn set_host_reentry_limit(&mut self, limit: usize) {
        #[cfg(feature = "boa")]
        {
            self.context
                .runtime_limits_mut()
                .set_host_recursion_limit(limit);
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = limit;
        }
    }

    /// A native `__rk_reenter(n)` that calls the page function `__rk_step(n)`.
    /// Tests use it to climb the native stack. A page does not get this
    /// function unless a test installs it.
    #[cfg(feature = "boa")]
    pub fn install_reentry_probe(&mut self) {
        use boa_engine::{
            js_string, Context, JsNativeError, JsObject, JsResult, JsValue as BoaValue,
            NativeFunction,
        };
        reentry_reset();
        let native = NativeFunction::from_copy_closure(
            |_this, args, context: &mut Context| -> JsResult<BoaValue> {
                let n = args
                    .first()
                    .and_then(|value| value.as_number())
                    .unwrap_or(0.0);
                reentry_note(n as usize);
                let step = context
                    .global_object()
                    .get(js_string!("__rk_step"), context)?;
                let function = step.as_object().ok_or_else(|| {
                    boa_engine::JsError::from_native(
                        JsNativeError::typ().with_message("no __rk_step"),
                    )
                })?;
                JsObject::call(
                    &function,
                    &BoaValue::undefined(),
                    &[BoaValue::from(n)],
                    context,
                )
            },
        );
        self.context
            .register_global_callable(js_string!("__rk_reenter"), 1, native)
            .expect("reentry probe");
    }

    /// DIALOGS: set the handler `__rk.modal(json)` calls for an alert, confirm or prompt, in every
    /// realm of this runtime: it takes the calling document's origin as the embedder gave it
    /// ([`Self::set_realm_origin`]; `null` if never given) and web_dialogs.js's request JSON, and
    /// returns the answer's JSON, blocking, with the wait outside the script budget (as
    /// `netSync`'s). `None` removes it (`modal` then returns `null`).
    pub fn set_modal_handler(&mut self, handler: Option<std::rc::Rc<dyn Fn(&str, &str) -> String>>) {
        #[cfg(feature = "boa")]
        {
            *self.modal.borrow_mut() = handler;
        }
        #[cfg(not(feature = "boa"))]
        let _ = handler;
    }

    /// SYNC-XHR: set the handler `__rk.netSync(json)` calls for a synchronous request, in every
    /// realm of this runtime: it takes the bridge's request JSON and returns the answer's JSON,
    /// blocking. `None` removes it (`netSync` then returns `null`).
    pub fn set_sync_net_handler(&mut self, handler: Option<std::rc::Rc<dyn Fn(&str) -> String>>) {
        #[cfg(feature = "boa")]
        {
            *self.sync_net.borrow_mut() = handler;
        }
        #[cfg(not(feature = "boa"))]
        let _ = handler;
    }

    /// Leave `bytes` for the embedder's scripts to take once with
    /// `__rk.takeBytes(key)`, as an `ArrayBuffer`. Whoever stashes also
    /// tells script the key; bytes nobody takes are dropped with
    /// [`drop_stashed_bytes`](Self::drop_stashed_bytes).
    pub fn stash_bytes(&mut self, key: u64, bytes: Vec<u8>) {
        #[cfg(feature = "boa")]
        self.byte_stash.borrow_mut().insert(key, bytes);
        #[cfg(not(feature = "boa"))]
        let _ = (key, bytes);
    }

    /// [`stash_bytes`](Self::stash_bytes) for bytes held as standard
    /// base64. `false` (and nothing stashed) when `base64` is not base64.
    pub fn stash_base64(&mut self, key: u64, base64: &str) -> bool {
        #[cfg(feature = "boa")]
        {
            match bytes::base64_decode(base64.as_bytes()) {
                Some(bytes) => {
                    self.stash_bytes(key, bytes);
                    true
                }
                None => false,
            }
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = (key, base64);
            false
        }
    }

    /// The bytes behind a blob URL (its fragment, if any, is not part of
    /// the name), for the document in `realm`: `None` when nothing stands
    /// behind it or it belongs to another origin. Reads the host's store:
    /// no script runs.
    pub fn blob_bytes(&self, realm: RealmId, url: &str) -> Option<Vec<u8>> {
        #[cfg(feature = "boa")]
        {
            let name = url.split('#').next().unwrap_or(url);
            self.blobs.borrow().get(realm.0, name).map(|record| record.bytes.clone())
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = (realm, url);
            None
        }
    }

    /// The origin of the document in `realm` (`null` for an opaque one),
    /// as the embedder knows it. Blob URLs made there carry it, and only
    /// documents of it reach them. A realm never told is opaque.
    pub fn set_realm_origin(&mut self, realm: RealmId, origin: &str) {
        #[cfg(feature = "boa")]
        self.blobs.borrow_mut().set_origin(realm.0, origin);
        #[cfg(not(feature = "boa"))]
        let _ = (realm, origin);
    }

    /// Where the random part of a blob URL comes from: `n` bytes of the
    /// OS random source. Without one, nothing is kept behind a blob URL.
    pub fn set_blob_random(&mut self, random: fn(usize) -> Option<Vec<u8>>) {
        #[cfg(feature = "boa")]
        {
            self.blobs.borrow_mut().random = Some(random);
        }
        #[cfg(not(feature = "boa"))]
        let _ = random;
    }

    /// Bound what this runtime's blob URLs keep alive, in bytes (the
    /// default is 256 MiB).
    pub fn set_blob_store_limit(&mut self, bytes: usize) {
        #[cfg(feature = "boa")]
        {
            self.blobs.borrow_mut().limit = Some(bytes);
        }
        #[cfg(not(feature = "boa"))]
        let _ = bytes;
    }

    /// The slot canvas pixels cross in (`__rk.pixelsOut`, `__rk.pixelsIn`):
    /// the embedder's canvas code holds a clone.
    #[cfg(feature = "boa")]
    pub fn pixel_slot(&self) -> PixelSlot {
        self.pixel_slot.clone()
    }

    /// Forget the bytes stashed under `key`, if script did not take them.
    pub fn drop_stashed_bytes(&mut self, key: u64) {
        #[cfg(feature = "boa")]
        self.byte_stash.borrow_mut().remove(&key);
        #[cfg(not(feature = "boa"))]
        let _ = key;
    }

    /// Define a global function `name` that calls `function`.
    pub fn register_host_function(
        &mut self,
        name: &str,
        length: usize,
        function: HostFunction,
    ) -> Result<(), JsError> {
        self.register_native(name, length, Box::new(move |args, _| function(args)), false, None)
    }

    /// [`register_host_function`](Self::register_host_function) for a
    /// dispatcher whose argument `op_arg` names the operation: the host
    /// call timing (`host_calls`, SCRIPT-SPLIT) keeps a row per operation.
    pub fn register_host_function_by_op(
        &mut self,
        name: &str,
        length: usize,
        op_arg: usize,
        function: HostFunction,
    ) -> Result<(), JsError> {
        self.register_native(name, length, Box::new(move |args, _| function(args)), false, Some(op_arg))
    }

    /// Register `name` in the current realm: a function that answers with a new object carrying the
    /// `[[IsHTMLDDA]]` slot (Annex B.3.6): `typeof` "undefined", falsy, `== null`. This is what `document.all`
    /// is; the page-facing prototype and members are set by script. Each call makes a distinct object.
    pub fn register_html_dda_function(&mut self, name: &str) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::{builtins::is_html_dda::IsHTMLDDA, JsObject, JsString, NativeFunction};
            let native = NativeFunction::from_copy_closure(|_this, _args, context| {
                let proto = context.intrinsics().constructors().object().prototype();
                Ok(JsObject::from_proto_and_data(Some(proto), IsHTMLDDA).into())
            });
            self.context
                .register_global_callable(JsString::from(name), 0, native)
                .map_err(|e| JsError::ExecutionError(e.to_string()))
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = name;
            Err(JsError::NotInitialized)
        }
    }

    /// Register `name` in the current realm: a function that answers with a
    /// native handle (see [`handle`]): an object owning the Rust value
    /// `function` returns, released after the object is collected; `null` when
    /// `function` returns `None` (DOM-NODE-TABLE). An object as the call's last
    /// argument is the handle's prototype (otherwise it has none), so a handle
    /// can be the script-facing object itself rather than a second object.
    pub fn register_handle_function(
        &mut self,
        name: &str,
        length: usize,
        function: HandleFunction,
    ) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::{JsString, NativeFunction};
            // SAFETY: the closure captures only `function`, which sees and returns no GC-managed
            // data (the crate's own `JsValue` in, a Rust value out), and the deadline.
            let deadline = self.deadline.clone();
            let native = unsafe {
                NativeFunction::from_closure(move |_this, args, context| {
                    // Refused past the script budget, as every host function is.
                    refuse_past_deadline(&deadline, context)?;
                    let proto = args.last().and_then(boa_engine::JsValue::as_object);
                    let args: Vec<JsValue> = args.iter().map(from_boa_value).collect();
                    Ok(match function(&args) {
                        // The shared shape `Object.create(proto)` gives: with a unique shape per
                        // handle, a read site missed its inline cache on every new wrapper.
                        Some(payload) => boa_engine::JsObject::<handle::NativeHandle>::new(
                            context.root_shape(),
                            proto,
                            handle::NativeHandle::new(payload),
                        )
                        .upcast()
                        .into(),
                        None => boa_engine::JsValue::null(),
                    })
                })
            };
            self.context
                .register_global_callable(JsString::from(name), length, native)
                .map_err(|e| JsError::ExecutionError(e.to_string()))
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = (name, length, function);
            Err(JsError::NotInitialized)
        }
    }

    /// Register `name` in the current realm: the DOM-NODE-TABLE sweep's move, done natively
    /// (in script it cost ~2 us per object in Boa). Called as
    /// `name(...args, table, tokens, slot, existing)`: `function(args)` names the groups; for
    /// each, every member `table[k]` (an object, when there is one) moves to the group's token:
    /// `table[k]` is deleted, `member[slot].tok` (an existing data property of the caller's
    /// record) is set to the token, and the token's `ws` gets
    /// it. A key with a token in `tokens` takes `existing(key)` (the live token or null) and
    /// adds to it; otherwise a new token `{ root, ws, n, byId: null, r }` is made, whose `r` is
    /// a handle owning the group's payload. Answers `[key, token, ...]` for the new tokens.
    /// Everything it writes is an own data property of the caller's own null-prototype objects,
    /// so no script-visible accessor runs.
    pub fn register_group_function(
        &mut self,
        name: &str,
        length: usize,
        function: GroupFunction,
    ) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::object::builtins::JsArray;
            use boa_engine::{js_string, JsObject, JsString, NativeFunction};
            // SAFETY: the closure captures only `function` (no GC-managed data in or out of it)
            // and the deadline; the objects it handles are the call's arguments.
            let deadline = self.deadline.clone();
            let native = unsafe {
                NativeFunction::from_closure(move |_this, args, context| {
                    refuse_past_deadline(&deadline, context)?;
                    let n = args.len();
                    if n < 4 {
                        return Ok(boa_engine::JsValue::null());
                    }
                    let (table, tokens, slot, existing) =
                        (&args[n - 4], &args[n - 3], &args[n - 2], &args[n - 1]);
                    let (Some(table), Some(tokens)) = (table.as_object(), tokens.as_object()) else {
                        return Ok(boa_engine::JsValue::null());
                    };
                    let Some(slot) = slot.as_symbol() else {
                        return Ok(boa_engine::JsValue::null());
                    };
                    let converted: Vec<JsValue> = args[..n - 4].iter().map(from_boa_value).collect();
                    let groups = function(&converted);
                    let made = JsArray::new(context)?;
                    let mut made_len = 0u32;
                    let (k_root, k_ws, k_n, k_by_id, k_r, k_tok) = (
                        js_string!("root"),
                        js_string!("ws"),
                        js_string!("n"),
                        js_string!("byId"),
                        js_string!("r"),
                        js_string!("tok"),
                    );
                    for group in groups {
                        let mut token = None;
                        if !tokens.get(group.key, context)?.is_undefined() {
                            if let Some(existing) = existing.as_object() {
                                let found = existing.call(
                                    &boa_engine::JsValue::undefined(),
                                    &[group.key.into()],
                                    context,
                                )?;
                                token = found.as_object();
                            }
                        }
                        let fresh = token.is_none();
                        let token = match token {
                            Some(t) => t,
                            None => {
                                let t = JsObject::with_null_proto();
                                t.create_data_property_or_throw(k_root.clone(), group.key, context)?;
                                // `ws` is index-keyed with no prototype: an append never meets a script setter.
                                t.create_data_property_or_throw(k_ws.clone(), JsObject::with_null_proto(), context)?;
                                t.create_data_property_or_throw(k_n.clone(), 0, context)?;
                                t.create_data_property_or_throw(k_by_id.clone(), boa_engine::JsValue::null(), context)?;
                                let r = JsObject::from_proto_and_data(None, handle::NativeHandle::new(group.payload));
                                t.create_data_property_or_throw(k_r.clone(), r, context)?;
                                t
                            }
                        };
                        let ws = token.get(k_ws.clone(), context)?;
                        let Some(ws) = ws.as_object() else { continue };
                        let by_id = token.get(k_by_id.clone(), context)?.as_object();
                        let mut count = token.get(k_n.clone(), context)?.as_number().unwrap_or(0.0) as u32;
                        for key in group.members {
                            let member = table.get(key, context)?;
                            let Some(member) = member.as_object() else { continue };
                            let Some(record) = member.get(slot.clone(), context)?.as_object() else { continue };
                            record.set(k_tok.clone(), token.clone(), false, context)?;
                            ws.create_data_property_or_throw(count, member.clone(), context)?;
                            count += 1;
                            if let Some(by_id) = &by_id {
                                by_id.create_data_property_or_throw(key, member.clone(), context)?;
                            }
                            table.delete_property_or_throw(key, context)?;
                        }
                        token.create_data_property_or_throw(k_n.clone(), count, context)?;
                        if fresh {
                            made.create_data_property_or_throw(made_len, group.key, context)?;
                            made.create_data_property_or_throw(made_len + 1, token, context)?;
                            made_len += 2;
                        }
                    }
                    Ok(made.into())
                })
            };
            self.context
                .register_global_callable(JsString::from(name), length, native)
                .map_err(|e| JsError::ExecutionError(e.to_string()))
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = (name, length, function);
            Err(JsError::NotInitialized)
        }
    }

    /// [`register_host_function`](Self::register_host_function), also
    /// handing `function` the position of the page's innermost frame that
    /// led to the call (the embedder's own frames and those in no named
    /// script passed over; one walk of the VM's frames per call).
    pub fn register_host_function_with_caller(
        &mut self,
        name: &str,
        length: usize,
        function: HostFunctionWithCaller,
    ) -> Result<(), JsError> {
        self.register_native(name, length, function, true, None)
    }

    /// [`register_host_function`](Self::register_host_function), also handing
    /// `function` the page's frames that led to the call, innermost first, with their
    /// function names: the embedder's own frames and those in no named script passed
    /// over (`diag::page_stack_for_log`). One walk of the VM's frames per call; runs no script.
    /// For rare calls whose origin is worth a log line (a navigation, NAV-FORMS).
    pub fn register_host_function_with_stack(
        &mut self,
        name: &str,
        length: usize,
        function: HostFunctionWithStack,
    ) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::{JsString, NativeFunction};

            let slot = host_calls::slot(name);
            let deadline = self.deadline.clone();
            // SAFETY: as in `register_native`: the closure sees and returns only the
            // crate's own `JsValue` and `ScriptFrame`, which hold no GC-managed data.
            let native = unsafe {
                NativeFunction::from_closure(move |_this, args, context| {
                    refuse_past_deadline(&deadline, context)?;
                    let _call = host_calls::enter(slot);
                    let args: Vec<JsValue> = args.iter().map(from_boa_value).collect();
                    let stack = diag::page_stack_for_log(context);
                    Ok(to_boa_value(function(&args, stack)))
                })
            };
            self.context
                .register_global_callable(JsString::from(name), length, native)
                .map_err(|e| JsError::ExecutionError(e.to_string()))
        }

        #[cfg(not(feature = "boa"))]
        {
            let _ = (name, length, function);
            Err(JsError::NotInitialized)
        }
    }

    fn register_native(
        &mut self,
        name: &str,
        length: usize,
        function: HostFunctionWithCaller,
        with_caller: bool,
        op_arg: Option<usize>,
    ) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::{JsString, NativeFunction};

            let slot = host_calls::slot(name);

            // SAFETY: `HostFunction` only ever sees and returns the
            // crate's own `JsValue`, which holds no GC-managed data, so the
            // closure captures nothing the collector would need to trace.
            let deadline = self.deadline.clone();
            let native = unsafe {
                NativeFunction::from_closure(move |_this, args, context| {
                    refuse_past_deadline(&deadline, context)?;
                    // SCRIPT-SPLIT: timed from here (conversions included) when on.
                    let mut call = host_calls::enter(slot);
                    let args: Vec<JsValue> = args.iter().map(from_boa_value).collect();
                    // The operation key only for a timed call: off, nothing more than the flag.
                    if let Some(i) = op_arg.filter(|_| call.timed()) {
                        call.op(host_calls::op_key(match args.get(i) {
                            Some(JsValue::String(op)) => Some(op.as_str()),
                            _ => None,
                        }));
                    }
                    let caller = match with_caller {
                        true => diag::caller_position(context, true),
                        false => None,
                    };
                    Ok(to_boa_value(function(&args, caller)))
                })
            };
            self.context
                .register_global_callable(JsString::from(name), length, native)
                .map_err(|e| JsError::ExecutionError(e.to_string()))
        }

        #[cfg(not(feature = "boa"))]
        {
            let _ = (name, length, function, with_caller, op_arg);
            Err(JsError::NotInitialized)
        }
    }

    /// Register `name` in the current realm: a function that runs its first
    /// argument, synchronously, as a classic script of THIS realm (the one
    /// current now), whatever realm calls it, and returns its completion
    /// value. An exception the script throws propagates to the caller.
    ///
    /// For `document.write` (JETSTREAM-IFRAME-SYNC): a frame's written
    /// scripts run inside the `write` call, in the frame's realm, as the
    /// parser reaches them. A classic script, not an indirect `eval`: its
    /// top-level `let`/`class` go to the realm's global lexical scope, shared
    /// with the realm's other scripts. No job runs inside it (Boa runs jobs
    /// only when asked), so no microtask checkpoint happens between written
    /// scripts, as in Chrome. The running script's deadline applies: past it,
    /// the call is refused like any host call.
    pub fn register_script_runner(&mut self, name: &str) -> Result<(), JsError> {
        #[cfg(feature = "boa")]
        {
            use boa_engine::{JsString, NativeFunction, Script, Source};
            let deadline = self.deadline.clone();
            // SAFETY: the closure captures only the deadline (no GC-managed
            // data). It must NOT capture the realm: a `Realm` held by an
            // untraced closure is a root the collector never releases, which
            // kept every navigated-away document alive (navigation_release_tests,
            // #1440). It needs none: Boa calls a native function in the realm it
            // was created in (`NativeFunctionObject::realm`, swapped in by the
            // call), so the context's realm here IS this function's realm.
            let native = unsafe {
                NativeFunction::from_closure(move |_this, args, context| {
                    if deadline.at.get().is_some_and(|at| std::time::Instant::now() >= at)
                        && !context.stop_finally_running()
                    {
                        return Err(boa_engine::error::RuntimeLimitError::LoopIteration.into());
                    }
                    let source = match args.first() {
                        Some(v) => v.to_string(context)?.to_std_string_escaped(),
                        None => return Ok(boa_engine::JsValue::undefined()),
                    };
                    Script::parse(Source::from_bytes(source.as_bytes()), None, context)
                        .and_then(|script| script.evaluate(context))
                })
            };
            self.context
                .register_global_callable(JsString::from(name), 1, native)
                .map_err(|e| JsError::ExecutionError(e.to_string()))
        }
        #[cfg(not(feature = "boa"))]
        {
            let _ = name;
            Err(JsError::NotInitialized)
        }
    }

    /// Convert Boa value to JsValue.
    #[cfg(feature = "boa")]
    fn convert_boa_value(&self, value: &boa_engine::JsValue) -> JsValue {
        from_boa_value(value)
    }

    /// Set a global variable.
    pub fn set_global(&mut self, name: &str, value: JsValue) -> Result<(), JsError> {
        self.globals.insert(name.to_string(), value.clone());

        // Set in the JS context
        let js_code = match value {
            JsValue::Undefined => format!("var {} = undefined;", name),
            JsValue::Null => format!("var {} = null;", name),
            JsValue::Boolean(b) => format!("var {} = {};", name, b),
            JsValue::Number(n) => format!("var {} = {};", name, n),
            JsValue::String(s) => format!("var {} = {:?};", name, s),
            _ => return Ok(()), // Complex types handled differently
        };

        self.evaluate_script(&js_code)?;
        Ok(())
    }

    /// Get a global variable.
    pub fn get_global(&mut self, name: &str) -> Result<JsValue, JsError> {
        self.evaluate_script(name)
    }

    /// Schedule a timeout (setTimeout equivalent).
    pub fn set_timeout(&mut self, code: &str, delay_ms: u32) -> TimerId {
        let id = TimerId::new();
        let timer = PendingTimer {
            callback: code.to_string(),
            delay: Duration::from_millis(delay_ms as u64),
            repeat: false,
        };

        self.timers.lock().unwrap().insert(id, timer);
        trace!(?id, delay_ms, "Timeout scheduled");
        id
    }

    /// Schedule an interval (setInterval equivalent).
    pub fn set_interval(&mut self, code: &str, interval_ms: u32) -> TimerId {
        let id = TimerId::new();
        let timer = PendingTimer {
            callback: code.to_string(),
            delay: Duration::from_millis(interval_ms as u64),
            repeat: true,
        };

        self.timers.lock().unwrap().insert(id, timer);
        trace!(?id, interval_ms, "Interval scheduled");
        id
    }

    /// Cancel a timeout or interval.
    pub fn clear_timer(&mut self, id: TimerId) {
        self.timers.lock().unwrap().remove(&id);
        trace!(?id, "Timer cleared");
    }

    /// Get pending timers that are due.
    pub fn get_due_timers(&self) -> Vec<(TimerId, String, bool)> {
        let timers = self.timers.lock().unwrap();
        timers
            .iter()
            .map(|(id, t)| (*id, t.callback.clone(), t.repeat))
            .collect()
    }

    /// Execute a timer callback.
    pub fn execute_timer(&mut self, id: TimerId) -> Result<(), JsError> {
        let timer = {
            let timers = self.timers.lock().unwrap();
            timers.get(&id).map(|t| (t.callback.clone(), t.repeat))
        };

        if let Some((callback, repeat)) = timer {
            self.evaluate_script(&callback)?;

            if !repeat {
                self.timers.lock().unwrap().remove(&id);
            }
        }

        Ok(())
    }

    /// Check if a global variable exists.
    pub fn has_global(&mut self, name: &str) -> bool {
        let check = format!("typeof {} !== 'undefined'", name);
        matches!(self.evaluate_script(&check), Ok(JsValue::Boolean(true)))
    }
}

#[cfg(feature = "boa")]
/// A host call past the script budget is refused with an error script cannot catch, until the
/// script has unwound (every host function and handle function runs this first). No deadline
/// (the default): the clock is not read. A `finally` the stop is running is answered: it was
/// entered past the deadline, and has a grace of its own.
#[cfg(feature = "boa")]
fn refuse_past_deadline(deadline: &ExecutionDeadline, context: &boa_engine::Context) -> boa_engine::JsResult<()> {
    let passed = deadline.at.get().and_then(|at| {
        let now = std::time::Instant::now();
        (now >= at).then(|| now - at)
    });
    let passed = passed.filter(|_| !context.stop_finally_running());
    if let Some(late) = passed {
        // Logged here, at the first refusal, and not only by whoever started the script: if
        // the stack then takes long to unwind, the log still says when.
        if !deadline.hit.replace(true) {
            deadline.late.set(Some(late));
            note_deadline_trip();
            tracing::warn!(
                late_ms = late.as_millis() as u64,
                "Script budget spent: host calls are refused until the script has unwound"
            );
        }
        // Boa's runtime-limit errors are the ones script cannot catch, and it has none for
        // time; `hit` says which limit this was.
        return Err(boa_engine::error::RuntimeLimitError::LoopIteration.into());
    }
    Ok(())
}

fn to_boa_value(value: JsValue) -> boa_engine::JsValue {
    use boa_engine::{JsString, JsValue as BoaValue};

    match value {
        JsValue::Null => BoaValue::null(),
        JsValue::Boolean(b) => BoaValue::from(b),
        JsValue::Number(n) => BoaValue::from(n),
        JsValue::String(s) => BoaValue::from(JsString::from(s.as_str())),
        JsValue::Undefined | JsValue::Object | JsValue::Array | JsValue::Function => {
            BoaValue::undefined()
        }
    }
}

/// SYNC-XHR: the slot behind `__rk.netSync` (see [`JsRuntime::set_sync_net_handler`]).
#[cfg(feature = "boa")]
type SyncNet = std::rc::Rc<std::cell::RefCell<Option<std::rc::Rc<dyn Fn(&str) -> String>>>>;

/// Run `wait` (a wait for the embedder, not script): the open turn's watchdog stamp is paused
/// through it, and the execution's deadline and the engine's charge (`outside_script_us`) are
/// moved by it.
#[cfg(feature = "boa")]
fn outside_script<T>(open: &ExecutionDeadline, wait: impl FnOnce() -> T) -> T {
    let stamp = open.stamp.borrow().clone();
    let paused = stamp.as_ref().map_or(0, |stamp| stamp.pause_turn());
    let began = std::time::Instant::now();
    let answer = wait();
    let waited = began.elapsed();
    if let Some(stamp) = stamp.as_ref() {
        stamp.resume_turn(paused, waited.as_micros() as u64);
    }
    if let Some(at) = open.at.get() {
        open.at.set(Some(at + waited));
    }
    OUTSIDE_SCRIPT_US.with(|total| total.set(total.get().saturating_add(waited.as_micros() as u64)));
    answer
}

/// DIALOGS: the slot behind `__rk.modal` (see [`JsRuntime::set_modal_handler`]).
#[cfg(feature = "boa")]
type Modal = std::rc::Rc<std::cell::RefCell<Option<std::rc::Rc<dyn Fn(&str, &str) -> String>>>>;

/// The host object [`JsRuntime::evaluate_with_host`] hands the embedder's
/// scripts: natives that write into `diag`, built here, before any script.
#[cfg(feature = "boa")]
fn host_object(
    diag: &std::rc::Rc<diag::Diagnostics>,
    byte_stash: &bytes::Stash,
    blobs: &bytes::Blobs,
    pixels: &bytes::PixelSlot,
    sync_net: &SyncNet,
    modal: &Modal,
    deadline: &std::rc::Rc<ExecutionDeadline>,
    context: &mut boa_engine::Context,
) -> boa_engine::JsObject {
    use boa_engine::{js_string, object::ObjectInitializer, NativeFunction};
    let reporter = diag.clone();
    // SAFETY: the closure holds an `Rc<Diagnostics>`, whose only GC handles
    // (the stack getter, report values never) stay rooted while it lives.
    let report_error = unsafe {
        NativeFunction::from_closure(move |this, args, context| {
            let value = args.first().cloned().unwrap_or_default();
            // Whose code threw it. Handed over from a `catch` (the usual
            // caller): the flag the VM noted for the value it caught. Handed
            // over for the page (`reportError(e)`, second argument `true`):
            // the page script calling that function.
            let for_the_page = args.get(1).and_then(boa_engine::JsValue::as_boolean) == Some(true);
            let withheld = if for_the_page {
                context.running_error_detail_withheld(0)
            } else {
                context.take_error_detail_note(&value)
            };
            match withheld {
                // Called on the host object (`__rk.reportError(e)`): the
                // realm's `error` event comes first, and can cancel the report.
                Some(withheld) => reporter.uncaught(this.as_object().as_ref(), &value, withheld, context),
                // No page script threw it: the host's own. Reported to the
                // host, with no event the page could hear or cancel.
                None => reporter.reported(&value, context),
            }
            Ok(boa_engine::JsValue::undefined())
        })
    };
    let noter = diag.clone();
    // SAFETY: as above.
    let unsupported = unsafe {
        NativeFunction::from_closure(move |_this, args, context| {
            if let (Some(interface), Some(member)) = (
                args.first().and_then(|a| a.as_string()),
                args.get(1).and_then(|a| a.as_string()),
            ) {
                noter.unsupported(&interface.to_std_string_escaped(), &member.to_std_string_escaped(), context);
            }
            Ok(boa_engine::JsValue::undefined())
        })
    };
    let mut host = ObjectInitializer::new(context);
    // Text the page's document owns that the embedder's scripts run for it
    // (an inline script, a string timer; a handler attribute's function):
    // compiled here as a page script reported in full, in one step. Each
    // takes text already computed (anything but a string is a TypeError:
    // nothing is converted, so no script runs to be read), and nothing is
    // kept afterwards on any path. The embedder's own `eval` and `Function`
    // stay the embedder's.
    let run_document_script = NativeFunction::from_fn_ptr(|_this, args, context| {
        use boa_engine::vm::{ErrorDetail, ErrorDetailScope};
        let Some(text) = args.first().and_then(|text| text.as_string()) else {
            return Err(boa_engine::JsNativeError::typ().with_message("document text must be a string").into());
        };
        let text = text.to_std_string_escaped();
        // A failure before any of the text's code ran (it does not parse,
        // it declares a name again) is the document's own, as its code is.
        let script = {
            let _detail = ErrorDetailScope::enter(ErrorDetail::Full);
            boa_engine::Script::parse(boa_engine::Source::from_bytes(text.as_bytes()), None, context)
                .and_then(|script| script.codeblock(context).map(|_| script))
                .map_err(|error| error.or_detail_withheld(false))?
        };
        script.evaluate(context).map_err(|error| error.or_detail_withheld(false))
    });
    let compile_document_function = NativeFunction::from_fn_ptr(|_this, args, context| {
        let (Some(parameters), Some(body)) =
            (args.first().and_then(|text| text.as_string()), args.get(1).and_then(|text| text.as_string()))
        else {
            return Err(boa_engine::JsNativeError::typ().with_message("document text must be a string").into());
        };
        boa_engine::builtins::function::BuiltInFunctionObject::compile_function_as(
            &parameters,
            &body,
            boa_engine::vm::ErrorDetail::Full,
            context,
        )
        .map(Into::into)
        .map_err(|error| error.or_detail_withheld(false))
    });
    host.function(report_error, js_string!("reportError"), 1)
        .function(unsupported, js_string!("unsupported"), 2)
        .function(run_document_script, js_string!("runDocumentScript"), 1)
        .function(compile_document_function, js_string!("compileDocumentFunction"), 2);
    bytes::install(&mut host, byte_stash, blobs, pixels);
    // SYNC-XHR: `netSync(json)` hands one request (the bridge's request JSON) to the embedder's
    // handler and returns its answer (JSON), blocking until it has one; `null` when no handler is
    // set. The handler is cloned out of the slot first, so a handler that set a new one would not
    // be holding the slot's borrow.
    let slot = sync_net.clone();
    let open = deadline.clone();
    // SAFETY: the closure holds `Rc`s to plain Rust state (no GC handles).
    let net_sync = unsafe {
        NativeFunction::from_closure(move |_this, args, _context| {
            let Some(handler) = slot.borrow().clone() else {
                return Ok(boa_engine::JsValue::null());
            };
            let request = args.first().and_then(boa_engine::JsValue::as_string).map(|s| s.to_std_string_escaped()).unwrap_or_default();
            let answer = outside_script(&open, || handler(&request));
            Ok(boa_engine::JsValue::from(boa_engine::JsString::from(answer.as_str())))
        })
    };
    // DIALOGS: `modal(realm, json)` hands an alert, confirm or prompt (web_dialogs.js's request
    // JSON) to the embedder's handler with the origin the embedder gave `realm`'s document (never
    // what the page says it is), and returns the answer (JSON), blocking as `netSync` does;
    // `null` when no handler is set.
    let slot = modal.clone();
    let open = deadline.clone();
    let origins = blobs.clone();
    // SAFETY: the closure holds `Rc`s to plain Rust state (no GC handles).
    let modal_wait = unsafe {
        NativeFunction::from_closure(move |_this, args, _context| {
            let Some(handler) = slot.borrow().clone() else {
                return Ok(boa_engine::JsValue::null());
            };
            let realm = args.first().and_then(boa_engine::JsValue::as_number).filter(|n| *n >= 0.0).map_or(usize::MAX, |n| n as usize);
            let origin = origins.borrow().origin_of(realm).to_string();
            let request = args.get(1).and_then(boa_engine::JsValue::as_string).map(|s| s.to_std_string_escaped()).unwrap_or_default();
            let answer = outside_script(&open, || handler(&origin, &request));
            Ok(boa_engine::JsValue::from(boa_engine::JsString::from(answer.as_str())))
        })
    };
    host.function(net_sync, js_string!("netSync"), 1);
    host.function(modal_wait, js_string!("modal"), 2);
    // FLIGHT-RECORDER: `fr(kind, a, b, now)` records a script-side event (kind: an index into
    // `rustkit_flight::Kind::ALL`; now: the page clock in ms). Present only while the recorder is
    // compiled in and switched on, so a call site guards with `if (__rk.fr)` and costs nothing else.
    if rustkit_flight::on() {
        let fr = NativeFunction::from_fn_ptr(|_this, args, _context| {
            let num = |i: usize| args.get(i).and_then(boa_engine::JsValue::as_number).unwrap_or(0.0);
            // The page clock first: a call with no kind (65535) only moves the recorder's copy of it,
            // which the engine's own events (a relayout, a frame) then carry.
            if let Some(now) = args.get(3).and_then(boa_engine::JsValue::as_number) {
                rustkit_flight::set_virtual_ms(now);
            }
            if let Some(kind) = rustkit_flight::Kind::from_index(num(0) as u16) {
                rustkit_flight::record(kind, num(1) as u64, num(2) as u64, "script");
            }
            Ok(boa_engine::JsValue::undefined())
        });
        host.function(fr, js_string!("fr"), 4);
    }
    let host = host.build();
    // The host object inherits from nothing: a name it does not own reads
    // as `undefined` and a first write makes an own property, with no
    // lookup through the realm's `Object.prototype`.
    host.set_prototype(None);
    host
}

#[cfg(feature = "boa")]
fn from_boa_value(value: &boa_engine::JsValue) -> JsValue {
    if value.is_undefined() {
        JsValue::Undefined
    } else if value.is_null() {
        JsValue::Null
    } else if let Some(b) = value.as_boolean() {
        JsValue::Boolean(b)
    } else if let Some(n) = value.as_number() {
        JsValue::Number(n)
    } else if let Some(s) = value.as_string() {
        JsValue::String(s.to_std_string_escaped())
    } else if let Some(obj) = value.as_object() {
        if obj.is_array() {
            JsValue::Array
        } else if obj.is_callable() {
            JsValue::Function
        } else {
            JsValue::Object
        }
    } else {
        JsValue::Undefined
    }
}

impl Default for JsRuntime {
    fn default() -> Self {
        Self::new().expect("Failed to create default JsRuntime")
    }
}

/// `depth=`, the host depth, both configured limits, and the deepest frame
/// count since this script started.
///
/// The interrupt log appends this. The check records it on the thread
/// because the interrupt hook has no context.
#[cfg(feature = "boa")]
#[must_use]
pub fn recursion_depth_log() -> String {
    let sample = boa_engine::vm::recursion_sample();
    format!(
        "depth={} host_depth={} recursion_limit={} host_limit={} max_depth={}",
        sample.frames, sample.host, sample.recursion_limit, sample.host_limit, sample.max_frames
    )
}

/// Native stack for a thread that runs page script: 16MB.
///
/// Set on the thread itself so a shipped binary does not depend on
/// `RUST_MIN_STACK` from the cargo config.
pub const SCRIPT_THREAD_STACK_SIZE: usize = 16 * 1024 * 1024;

/// Start a thread that will run page script, with
/// [`SCRIPT_THREAD_STACK_SIZE`] of stack.
///
/// Boa re-enters the VM on the native stack for every host callback (a
/// setter, a getter, `call` from a native), so a deep chain of those needs
/// a bigger stack than Rust's 2MB default for spawned threads.
pub fn spawn_script_thread<F, T>(name: &str, f: F) -> std::io::Result<std::thread::JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .name(name.into())
        .stack_size(SCRIPT_THREAD_STACK_SIZE)
        .spawn(move || {
            set_thread_native_stack_budget(Some(SCRIPT_THREAD_STACK_SIZE / 2));
            f()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M2 / #1005: dropping a runtime takes the stack getter so Boa GC can
    /// free the realm. Without this, getter → realm → natives → Diagnostics
    /// → getter keeps every navigated document's realm (~10 MB each).
    #[cfg(feature = "boa")]
    #[test]
    fn dropping_a_runtime_takes_the_stack_getter() {
        let runtime = JsRuntime::new().unwrap();
        let diag = runtime.diag.clone();
        assert!(
            diag.stack_getter.borrow().is_some(),
            "a live runtime holds Error.prototype.stack's getter"
        );
        drop(runtime);
        assert!(
            diag.stack_getter.borrow().is_none(),
            "Drop must take the getter so the realm is not rooted forever"
        );
    }

    #[test]
    fn test_basic_evaluation() {
        let mut runtime = JsRuntime::new().unwrap();

        let result = runtime.evaluate_script("1 + 2").unwrap();
        assert!(matches!(result, JsValue::Number(n) if (n - 3.0).abs() < f64::EPSILON));
    }

    #[test]
    fn test_string_evaluation() {
        let mut runtime = JsRuntime::new().unwrap();

        let result = runtime.evaluate_script("'hello' + ' world'").unwrap();
        assert!(matches!(result, JsValue::String(s) if s == "hello world"));
    }

    #[test]
    fn test_boolean_evaluation() {
        let mut runtime = JsRuntime::new().unwrap();

        let result = runtime.evaluate_script("true && false").unwrap();
        assert!(matches!(result, JsValue::Boolean(false)));
    }

    #[test]
    fn test_global_variable() {
        let mut runtime = JsRuntime::new().unwrap();

        runtime
            .set_global("testVar", JsValue::Number(42.0))
            .unwrap();
        let result = runtime.evaluate_script("testVar * 2").unwrap();
        assert!(matches!(result, JsValue::Number(n) if (n - 84.0).abs() < f64::EPSILON));
    }

    #[test]
    fn test_console_exists() {
        let mut runtime = JsRuntime::new().unwrap();
        assert!(runtime.has_global("console"));
    }

    #[test]
    fn test_console_log() {
        let mut runtime = JsRuntime::new().unwrap();

        // Should not error
        runtime.evaluate_script("console.log('test')").unwrap();
    }

    #[test]
    fn test_timer_scheduling() {
        let mut runtime = JsRuntime::new().unwrap();

        let id1 = runtime.set_timeout("console.log('timeout')", 100);
        let id2 = runtime.set_interval("console.log('interval')", 50);

        assert_ne!(id1, id2);

        let timers = runtime.get_due_timers();
        assert_eq!(timers.len(), 2);

        runtime.clear_timer(id1);
        let timers = runtime.get_due_timers();
        assert_eq!(timers.len(), 1);
    }

    #[test]
    fn past_the_execution_deadline_a_host_call_unwinds_script_that_cannot_catch_it() {
        let mut runtime = JsRuntime::new().unwrap();
        let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let seen = calls.clone();
        runtime
            .register_host_function(
                "host",
                0,
                Box::new(move |_| {
                    seen.set(seen.get() + 1);
                    JsValue::Undefined
                }),
            )
            .unwrap();
        runtime
            .evaluate_script("var reached = [], caught = false;")
            .unwrap();
        let spin = "[1, 2, 3].forEach(function (n) { try { host(); } catch (e) { caught = true; } reached.push(n); });";

        // No deadline, and one that has not come: the host answers.
        runtime.evaluate_script(spin).unwrap();
        runtime.set_execution_deadline(Some(std::time::Instant::now() + Duration::from_secs(60)));
        runtime.evaluate_script(spin).unwrap();
        assert_eq!(calls.get(), 6);
        assert!(!runtime.take_deadline_hit());

        // Past it: the first host call ends the script, through the
        // `forEach` and the `try`, before the host function runs.
        runtime.set_execution_deadline(Some(std::time::Instant::now()));
        assert!(runtime.evaluate_script(spin).is_err());
        assert_eq!(calls.get(), 6);
        assert!(runtime.take_deadline_hit());
        assert!(!runtime.take_deadline_hit());

        // The stop comes where script next calls the host, and says how
        // late that was: this script computes for a while first.
        runtime.set_execution_deadline(Some(std::time::Instant::now()));
        assert_eq!(runtime.take_deadline_overrun(), None);
        let busy = "var t = Date.now(); [1].forEach(function () { while (Date.now() - t < 30) {} host(); });";
        assert!(runtime.evaluate_script(busy).is_err());
        let late = runtime.take_deadline_overrun().expect("the stop reports how late it came");
        // `Date.now()` counts whole milliseconds, so the 30 ms loop is a
        // little under 30 ms of wall clock.
        assert!(late >= Duration::from_millis(20), "{late:?}");
        assert_eq!(runtime.take_deadline_overrun(), None);
        assert!(runtime.take_deadline_hit());

        // Lifted: the runtime runs script again, and nothing was caught.
        runtime.set_execution_deadline(None);
        let result = runtime.evaluate_script("host(); caught === false && reached.length === 6").unwrap();
        assert!(matches!(result, JsValue::Boolean(true)), "{result:?}");
        assert_eq!(calls.get(), 7);
    }

    #[test]
    fn test_function_execution() {
        let mut runtime = JsRuntime::new().unwrap();

        runtime
            .evaluate_script("function add(a, b) { return a + b; }")
            .unwrap();
        let result = runtime.evaluate_script("add(2, 3)").unwrap();
        assert!(matches!(result, JsValue::Number(n) if (n - 5.0).abs() < f64::EPSILON));
    }

    #[test]
    fn test_object_creation() {
        let mut runtime = JsRuntime::new().unwrap();

        let result = runtime.evaluate_script("({ name: 'test' })").unwrap();
        assert!(matches!(result, JsValue::Object));
    }

    #[test]
    fn test_array_creation() {
        let mut runtime = JsRuntime::new().unwrap();

        let result = runtime.evaluate_script("[1, 2, 3]").unwrap();
        assert!(matches!(result, JsValue::Array));
    }

    #[test]
    fn a_runaway_loop_throws_instead_of_hanging() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime.set_loop_iteration_limit(10_000);
        let result = runtime.evaluate_script("try { while (true) {} } catch (e) {} 'caught'");
        assert!(result.is_err(), "the limit must not be catchable: {result:?}");
        // The runtime is still usable afterwards.
        let after = runtime.evaluate_script("1 + 1").unwrap();
        assert!(matches!(after, JsValue::Number(n) if n == 2.0));
    }

    #[test]
    fn promise_reactions_run() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime
            .evaluate_script("var done = false; Promise.resolve().then(function() { done = true; });")
            .unwrap();
        let done = runtime.evaluate_script("done").unwrap();
        assert!(matches!(done, JsValue::Boolean(true)));
    }

    #[test]
    fn a_runaway_microtask_chain_throws_instead_of_hanging() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime.set_max_job_iterations(500);
        let result = runtime.evaluate_script("function again() { Promise.resolve().then(again); } again();");
        assert!(result.is_err(), "runaway microtask chain must error instead of hanging: {result:?}");
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("Job queue") || err_msg.contains("limit"), "error must mention limit: {err_msg}");
        // The runtime is still usable afterwards.
        let after = runtime.evaluate_script("1 + 1").unwrap();
        assert!(matches!(after, JsValue::Number(n) if n == 2.0));
    }

    #[test]
    fn strict_mode_in_config_is_respected() {
        let mut strict_rt = JsRuntime::with_config(JsRuntimeConfig {
            strict_mode: true,
            ..Default::default()
        }).unwrap();
        let result = strict_rt.evaluate_script("undeclaredVar = 42;");
        assert!(result.is_err(), "assignment to undeclared variable must fail in strict mode");

        let mut non_strict_rt = JsRuntime::with_config(JsRuntimeConfig {
            strict_mode: false,
            ..Default::default()
        }).unwrap();
        let result2 = non_strict_rt.evaluate_script("undeclaredVar = 42;");
        assert!(result2.is_ok(), "assignment to undeclared variable succeeds in non-strict mode");
    }

    #[test]
    fn job_timeout_in_config_is_respected() {
        let mut runtime = JsRuntime::with_config(JsRuntimeConfig {
            timeout: Some(Duration::from_millis(20)),
            max_job_iterations: 1_000_000,
            ..Default::default()
        }).unwrap();
        // Infinite recursion with timeout
        let result = runtime.evaluate_script("function loop() { Promise.resolve().then(loop); } loop();");
        assert!(result.is_err(), "must timeout rather than hanging");
        let err = result.unwrap_err().to_string();
        assert!(err.contains("timeout") || err.contains("limit"), "must report timeout or limit: {err}");
        // Runtime remains usable
        let after = runtime.evaluate_script("40 + 2").unwrap();
        assert!(matches!(after, JsValue::Number(n) if n == 42.0));
    }

    #[test]
    fn host_functions_take_and_return_primitives() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime
            .register_host_function(
                "__host_echo",
                2,
                Box::new(|args| match args {
                    [JsValue::String(s), JsValue::Number(n)] => {
                        JsValue::String(format!("{s}:{n}"))
                    }
                    [JsValue::Object] => JsValue::Object,
                    _ => JsValue::Null,
                }),
            )
            .unwrap();
        let echoed = runtime.evaluate_script("__host_echo('a', 2)").unwrap();
        assert!(matches!(echoed, JsValue::String(s) if s == "a:2"));
        let none = runtime.evaluate_script("__host_echo()").unwrap();
        assert!(matches!(none, JsValue::Null));
        // A non-primitive return reaches script as undefined.
        let object = runtime.evaluate_script("typeof __host_echo({})").unwrap();
        assert!(matches!(object, JsValue::String(s) if s == "undefined"));
    }

    #[test]
    fn test_error_handling() {
        let mut runtime = JsRuntime::new().unwrap();

        let result = runtime.evaluate_script("nonexistent.property");
        assert!(result.is_err());
    }

    #[test]
    fn console_handler_receives_flushed_logs_without_recursion() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |level, msg, _at, _stack| {
            recv_clone.lock().unwrap().push((format!("{level:?}"), msg.to_string()));
        }));

        runtime.evaluate_script("console.log('hello', 'world'); console.warn('caution');").unwrap();

        let logs = received.lock().unwrap().clone();
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0], ("Log".to_string(), "hello world".to_string()));
        assert_eq!(logs[1], ("Warn".to_string(), "caution".to_string()));

        // Subsequent script evaluation only delivers new logs (buffer was flushed)
        runtime.evaluate_script("console.error('oops');").unwrap();
        let logs2 = received.lock().unwrap().clone();
        assert_eq!(logs2.len(), 3);
        assert_eq!(logs2[2], ("Error".to_string(), "oops".to_string()));
    }

    /// When each console call reached the handler, and its line.
    fn timed_handler(runtime: &mut JsRuntime) -> Arc<Mutex<Vec<(std::time::Instant, String)>>> {
        let got = Arc::new(Mutex::new(Vec::new()));
        let sink = got.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, _at, _stack| {
            sink.lock().unwrap().push((std::time::Instant::now(), msg.to_string()));
        }));
        got
    }

    const SPIN_300_MS: &str = "console.log('first'); \
        const t = Date.now(); while (Date.now() - t < 300) {} \
        console.log('second');";

    #[test]
    fn a_live_console_call_reaches_the_handler_while_the_script_runs() {
        // T6d: the calls were held until the script ended, so a panel saw
        // nothing of a long script's console until it was over.
        let mut runtime = JsRuntime::new().unwrap();
        let got = timed_handler(&mut runtime);
        runtime.set_console_live(Some(Box::new(|| true)));
        runtime.evaluate_script(SPIN_300_MS).unwrap();
        let got = got.lock().unwrap().clone();
        let lines: Vec<_> = got.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(lines, ["first", "second"]);
        let gap = got[1].0 - got[0].0;
        assert!(gap >= std::time::Duration::from_millis(250), "'first' came with the flush: {gap:?} apart");
    }

    #[test]
    fn with_live_off_the_calls_still_wait_for_the_flush() {
        let mut runtime = JsRuntime::new().unwrap();
        let got = timed_handler(&mut runtime);
        runtime.set_console_live(Some(Box::new(|| false)));
        runtime.evaluate_script(SPIN_300_MS).unwrap();
        let got = got.lock().unwrap().clone();
        let lines: Vec<_> = got.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(lines, ["first", "second"]);
        // Handed over live, 'first' would come a whole spin (300 ms) early.
        assert!(got[1].0 - got[0].0 < std::time::Duration::from_millis(250), "not handed over together");
    }

    #[test]
    fn live_calls_go_to_the_handler_set_last_whatever_the_order() {
        // #810 R1 nit 1: the live delivery took the handlers set when
        // `set_console_live` ran, so a handler set after it got only the
        // flushed calls.
        let mut runtime = JsRuntime::new().unwrap();
        runtime.set_console_live(Some(Box::new(|| true)));
        let first = timed_handler(&mut runtime);
        let got = timed_handler(&mut runtime);
        runtime.evaluate_script(SPIN_300_MS).unwrap();
        assert!(first.lock().unwrap().is_empty(), "a replaced handler got calls");
        let got = got.lock().unwrap().clone();
        assert_eq!(got.len(), 2);
        let gap = got[1].0 - got[0].0;
        assert!(gap >= std::time::Duration::from_millis(250), "'first' came with the flush: {gap:?} apart");
    }

    #[test]
    fn calls_held_past_the_live_cap_are_counted_while_the_script_hangs() {
        // #810 review: a hot loop past the cap, then a hang. The held calls
        // wait for the script's end, and nothing outside the page could see
        // that any were waiting.
        let mut runtime = JsRuntime::new().unwrap();
        let got = timed_handler(&mut runtime);
        runtime.set_console_live(Some(Box::new(|| true)));
        let held = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        runtime.set_console_held_counter(Some(held.clone()));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (held, got, done) = (held.clone(), got.clone(), done.clone());
            std::thread::spawn(move || {
                let mut last = None;
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    // Count, delivered, count again: a flush landing between
                    // the reads changes the count, and the pair is skipped.
                    let n = held.load(std::sync::atomic::Ordering::SeqCst);
                    let delivered = got.lock().unwrap().len();
                    if n > 0 && held.load(std::sync::atomic::Ordering::SeqCst) == n {
                        last = Some((n, delivered));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                last
            })
        };
        runtime
            .evaluate_script(
                "for (let i = 0; i < 300; i++) console.log(i); \
                 const t = Date.now(); while (Date.now() - t < 500) {}",
            )
            .unwrap();
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        let (n, delivered) = reader.join().unwrap().expect("no held call was ever counted");
        assert_eq!(n + delivered, 300, "held {n} + delivered {delivered}");
        assert_eq!(held.load(std::sync::atomic::Ordering::Relaxed), 0, "the flush left a count");
        assert_eq!(got.lock().unwrap().len(), 300);
    }

    #[test]
    fn a_reader_arriving_mid_script_gets_each_call_once_in_order() {
        // T6 R1 condition 4: decided per call. Calls held before the reader
        // came go first, and the flush at the end repeats none of them.
        let mut runtime = JsRuntime::new().unwrap();
        let got = timed_handler(&mut runtime);
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        // Off for the first two calls, on from the third.
        runtime.set_console_live(Some(Box::new(move || n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 2)));
        runtime
            .evaluate_script("console.log('a'); console.log('b'); console.log('c'); console.log('d');")
            .unwrap();
        let lines: Vec<_> = got.lock().unwrap().iter().map(|(_, l)| l.clone()).collect();
        assert_eq!(lines, ["a", "b", "c", "d"]);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 4, "not asked once per call");
    }

    #[test]
    fn a_hot_loop_is_capped_and_says_how_many_were_dropped() {
        let mut runtime = JsRuntime::new().unwrap();
        let got = timed_handler(&mut runtime);
        runtime.set_console_live(Some(Box::new(|| true)));
        runtime.evaluate_script("for (let i = 0; i < 3000; i++) console.log(i);").unwrap();
        let lines: Vec<_> = got.lock().unwrap().iter().map(|(_, l)| l.clone()).collect();
        let notes: Vec<_> = lines.iter().filter(|l| l.contains("console calls dropped")).collect();
        assert!(!notes.is_empty(), "no dropped line");
        let dropped: usize = notes.iter().map(|l| l.split(' ').next().unwrap().parse::<usize>().unwrap()).sum();
        assert_eq!(lines.len() - notes.len() + dropped, 3000, "calls lost without a count");
        assert!(dropped > 0, "not capped");
        assert!(notes.iter().all(|l| l.ends_with("; console rate cap)")), "the dropped line names no cause: {notes:?}");
        // The newest calls are the ones kept.
        assert_eq!(lines.last().map(String::as_str), Some("2999"));
    }

    /// Every member of the WHATWG Console namespace is a function. A page
    /// that calls one the engine lacked threw "not a callable function" and
    /// lost the rest of its code: squarespace's homepage bundle calls
    /// `console.table(t)` while it boots and never mounted its app.
    #[test]
    fn every_console_namespace_member_is_a_function() {
        let mut runtime = JsRuntime::new().unwrap();
        let missing = runtime
            .evaluate_script(
                "['assert', 'clear', 'count', 'countReset', 'debug', 'dir', 'dirxml', 'error', 'group',
                  'groupCollapsed', 'groupEnd', 'info', 'log', 'table', 'time', 'timeEnd', 'timeLog',
                  'trace', 'warn'].filter(function (m) { return typeof console[m] !== 'function'; }).join(' ')",
            )
            .unwrap();
        assert!(matches!(&missing, JsValue::String(m) if m.is_empty()), "missing console members: {missing:?}");
        let after = runtime
            .evaluate_script_named(
                "var t = {location: 'https://a.test/', lang: 'en'};\nconsole.table(t);\nvar booted = true;\nbooted",
                "inline#1",
            )
            .unwrap();
        assert!(matches!(after, JsValue::Boolean(true)), "{after:?}");
    }

    /// What each member prints, as the Console standard's printer gets it:
    /// `table` and `dir` print their data, `assert` prints only when its
    /// condition is false, `count` and `time` keep per-label state, and
    /// `group` prints its label.
    #[test]
    fn console_namespace_members_print_as_the_standard_says() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |level, msg, _at, _stack| {
            recv_clone.lock().unwrap().push((format!("{level:?}"), msg.to_string()));
        }));
        runtime
            .evaluate_script(
                "console.table([1, 2], ['a']); console.dir('d', 'ignored'); console.dirxml('x', 1);
                 console.assert(true, 'never'); console.assert(false, 'bad', 2); console.assert(0, {}); console.assert(false);
                 console.count(); console.count(); console.count('k'); console.countReset(); console.count();
                 console.group('g'); console.groupCollapsed(); console.groupEnd(); console.clear();
                 console.trace('tr');
                 console.time('t'); console.timeLog('t', 'mid'); console.timeEnd('t'); console.timeEnd('t');",
            )
            .unwrap();
        let lines = received.lock().unwrap().clone();
        let fixed: Vec<(&str, &str)> = lines[..13].iter().map(|(l, m)| (l.as_str(), m.as_str())).collect();
        assert_eq!(
            fixed,
            vec![
                ("Log", "[object Array]"),
                ("Log", "d"),
                ("Log", "x 1"),
                ("Error", "Assertion failed: bad 2"),
                ("Error", "Assertion failed [object Object]"),
                ("Error", "Assertion failed"),
                ("Info", "default: 1"),
                ("Info", "default: 2"),
                ("Info", "k: 1"),
                ("Info", "default: 1"),
                ("Log", "g"),
                ("Log", "tr"),
                ("Info", lines[12].1.as_str()),
            ]
        );
        assert_eq!(lines.len(), 15, "{lines:?}");
        assert_eq!(lines[14], ("Warn".to_string(), "Timer 't' does not exist".to_string()));
        let (log_line, end_line) = (&lines[12].1, &lines[13].1);
        assert!(log_line.starts_with("t: ") && log_line.ends_with("ms mid"), "{log_line}");
        assert!(end_line.starts_with("t: ") && end_line.ends_with("ms"), "{end_line}");
        assert_eq!(lines[13].0, "Info");
    }

    #[test]
    fn console_calls_carry_the_named_scripts_position() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, at, _stack| {
            recv_clone.lock().unwrap().push((msg.to_string(), at.cloned()));
        }));
        runtime
            .evaluate_script_named("var a = 1;\nfunction f() {\n  console.log('in f');\n}\nf();", "inline#4")
            .unwrap();
        // Unnamed: no position.
        runtime.evaluate_script("console.log('anonymous')").unwrap();
        let logs = received.lock().unwrap().clone();
        assert_eq!(
            logs,
            vec![
                (
                    "in f".to_string(),
                    Some(ScriptPosition { path: "inline#4".into(), line: 3, column: 14 })
                ),
                ("anonymous".to_string(), None),
            ]
        );
    }

    #[test]
    fn a_named_script_names_itself_in_its_errors() {
        let mut runtime = JsRuntime::new().unwrap();
        let err = runtime.evaluate_script_named("1;\n  null.x;", "inline#2").unwrap_err();
        assert!(err.to_string().contains("(inline#2:2:"), "{err}");
    }

    #[test]
    fn script_source_is_kept_only_while_capture_is_on() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime.evaluate_script_named("var box = {};\nbox.missing(1);\n", "inline#1").ok();
        assert!(runtime.script_source("inline#1").is_none());
        runtime.set_capture_script_sources(true);
        runtime.evaluate_script_named("var box = {};\nbox.missing(1);\n", "inline#2").ok();
        let kept = runtime.script_source("inline#2").expect("captured");
        assert!(kept.contains("box.missing(1)"), "{kept}");
        assert!(runtime.script_source("inline#1").is_none(), "scripts from before capture stay unstored");
        runtime.set_capture_script_sources(false);
        assert!(runtime.script_source("inline#2").is_none());
    }

    /// A thrown value that is not an error is described (`[object Object]`,
    /// the string itself), never pretty-printed with its properties, and
    /// keeps its frames; an error-like object (a prototype of
    /// `Error.prototype`) keeps its name and message.
    #[test]
    fn a_thrown_non_error_is_described_not_printed() {
        let mut runtime = JsRuntime::new().unwrap();
        let err = runtime
            .evaluate_script_named("1;\nthrow {user: 'a', token: 'SECRET'};", "inline#1")
            .unwrap_err()
            .to_string();
        assert!(err.contains("[object Object]\n    at <main> (inline#1:2:"), "{err}");
        assert!(!err.contains("SECRET"), "{err}");
        let err = runtime.evaluate_script_named("throw 'plain';", "inline#2").unwrap_err().to_string();
        assert!(err.contains("plain\n    at <main> (inline#2:1:"), "{err}");
        let err = runtime
            .evaluate_script_named(
                "function D(m, n) { this.message = m; this.name = n; }\nD.prototype = Object.create(Error.prototype);\nthrow new D('no', 'NotSupportedError');",
                "inline#3",
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("NotSupportedError: no\n    at <main> (inline#3:3:"), "{err}");
    }

    #[test]
    fn unhandled_rejections_are_reported_only_when_tracked_and_unhandled() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime.evaluate_script("Promise.reject(new Error('untracked'));").unwrap();
        assert!(runtime.take_error_reports().is_empty());

        runtime.set_error_reports(true, false);
        runtime
            .evaluate_script_named(
                "Promise.reject(new TypeError('lost'));\nPromise.reject(1).catch(function () {});\nvar late = Promise.reject('late'); late.then(null, function () {});",
                "inline#1",
            )
            .unwrap();
        let rejections = runtime.take_error_reports();
        assert_eq!(rejections.len(), 1, "{rejections:?}");
        let r = &rejections[0];
        assert_eq!((r.value, r.name, r.message.as_deref(), r.message_len, r.rejection), ("error", Some("TypeError"), None, Some(4), true));
        assert_eq!(r.frames, vec![ScriptPosition { path: "inline#1".into(), line: 1, column: 16 }]);
        assert!(runtime.take_error_reports().is_empty(), "taken once");
    }

    #[test]
    fn console_flush_handles_throwing_tostring_gracefully() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, _at, _stack| {
            recv_clone.lock().unwrap().push(msg.to_string());
        }));

        runtime
            .evaluate_script("console.log('val:', { toString() { throw new Error('boom'); } });")
            .unwrap();

        // The page's `toString` is never called: an object is its tag.
        let logs = received.lock().unwrap().clone();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0], "val: [object Object]");
    }

    /// The line is built at the call, from the values as they are then, and
    /// none of the page's code runs: not `toString`, not a getter, not a
    /// Proxy trap, neither at the call nor when the engine drains the log.
    #[test]
    fn console_lines_run_no_page_code_and_are_built_at_the_call() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, _at, _stack| {
            recv_clone.lock().unwrap().push(msg.to_string());
        }));
        runtime
            .evaluate_script(
                "var n = 0;
                 var o = { toString() { n += 100; return 'side'; } };
                 var p = new Proxy({}, { get() { n += 1; throw new Error('trap'); } });
                 var e = new TypeError('bad thing');
                 var arr = [1, 2];
                 console.log(o, p, e, arr, Symbol('s'), 12, null, undefined, 'text', 10n);
                 arr.push(3);",
            )
            .unwrap();
        assert_eq!(
            received.lock().unwrap().clone(),
            vec!["[object Object] [object Object] TypeError: bad thing [object Array] Symbol(s) 12 null undefined text 10"]
        );
        assert_eq!(runtime.evaluate_script("n").unwrap().is_truthy(), false, "page code ran");
    }

    /// Nothing page script can reach turns redaction off or writes a line
    /// of its own: the console methods are natives, the flag and the queue
    /// live in Rust, and no prototype the page can patch is used.
    #[test]
    fn page_script_cannot_switch_redaction_off_or_forge_console_lines() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, _at, _stack| {
            recv_clone.lock().unwrap().push(msg.to_string());
        }));
        runtime.set_console_redaction(true);
        runtime
            .evaluate_script(
                "var secret = 'SECRET';
                 try { console.__rustkit_capture(false); } catch (e) {}
                 try { console._logs.push({level: 'error', msg: 'FORGED'}); } catch (e) {}
                 console._flush = function () { return [{level: 'error', msg: 'FORGED'}]; };
                 __rustkit_console_format = function () { return 'FORGED'; };
                 Function.prototype.apply = function () { return 'FORGED'; };
                 Array.prototype.push = function () { return 0; };
                 Array.from = function () { return ['FORGED']; };
                 JSON.stringify = function () { return 'FORGED'; };
                 String = function () { return 'FORGED'; };
                 Object.prototype[Symbol.toPrimitive] = function () { return 'FORGED'; };
                 Object.defineProperty(Object.prototype, 'msg', { get: function () { return 'FORGED'; } });
                 console.log(secret, 1);",
            )
            .unwrap();
        assert_eq!(received.lock().unwrap().clone(), vec!["<string len=6> <number>"]);
    }

    /// A shape handler gets each call's types and lengths while the console
    /// handler keeps the text, for the same calls in the same order.
    #[test]
    fn a_shape_handler_gets_shapes_beside_the_text_line() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let texts = received.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, _at, _stack| {
            texts.lock().unwrap().push(format!("text {msg}"));
        }));
        let shapes = received.clone();
        runtime.set_console_shape_handler(Box::new(move |_level, msg, _at, _stack| {
            shapes.lock().unwrap().push(format!("shape {msg}"));
        }));
        runtime.evaluate_script("console.log('SECRET', 1); console.warn({a: 'SECRET'});").unwrap();
        assert_eq!(
            received.lock().unwrap().clone(),
            vec!["text SECRET 1", "shape <string len=6> <number>", "text [object Object]", "shape [object Object]"]
        );
    }

    /// A page that logs without end holds at most 1024 lines between flushes.
    #[test]
    fn console_lines_waiting_for_a_flush_are_bounded() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, _at, _stack| {
            recv_clone.lock().unwrap().push(msg.to_string());
        }));
        let module = runtime.begin_module("https://a.test/m.js", "for (let i = 0; i < 5000; i++) console.log(i);");
        assert!(module.is_ok());
        let _ = runtime.poll_module(&module.unwrap());
        runtime.flush_console();
        let lines = received.lock().unwrap().clone();
        // The 1024 newest, after a line counting the rest (T6d).
        assert_eq!(lines.len(), 1 + 1024);
        assert_eq!(lines[0], "3976 console calls dropped (more than 1024 held)");
        assert_eq!(lines.last().map(String::as_str), Some("4999"));
    }

    /// Code with no named script of its own (`eval`) has no position; the
    /// caller's position is not passed off as its.
    #[test]
    fn a_console_call_from_eval_code_has_no_position() {
        let mut runtime = JsRuntime::new().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = received.clone();
        runtime.set_console_handler(Box::new(move |_level, msg, at, _stack| {
            recv_clone.lock().unwrap().push((msg.to_string(), at.cloned()));
        }));
        runtime.evaluate_script_named("1;\neval(\"console.log('in eval')\");", "inline#1").unwrap();
        assert_eq!(received.lock().unwrap().clone(), vec![("in eval".to_string(), None)]);
    }

    /// A rejection's reason is described without its `toString` or a
    /// `stack` getter of the page's.
    #[test]
    fn describing_a_rejection_runs_no_page_code() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime.set_error_reports(true, true);
        runtime
            .evaluate_script_named(
                "var n = 0;
                 Promise.reject({ toString() { n += 1; return 'x'; } });
                 var e = new Error('plain');
                 Object.defineProperty(e, 'stack', { get() { n += 10; return 'fake'; } });
                 Object.defineProperty(e, 'name', { get() { n += 100; return 'Fake'; } });
                 Promise.reject(e);",
                "inline#1",
            )
            .unwrap();
        let rejections = runtime.take_error_reports();
        assert_eq!(rejections.len(), 2);
        assert_eq!((rejections[0].value, rejections[0].message.as_deref()), ("object", None));
        assert_eq!((rejections[1].name, rejections[1].message.as_deref()), (Some("Error"), Some("plain")));
        assert_eq!(rejections[1].frames.first().map(|f| f.line), Some(3), "the stack is where the error was made: {rejections:?}");
        assert_eq!(runtime.evaluate_script("n").unwrap().is_truthy(), false, "page code ran");
    }

    /// One function declared in `eval` code, which throws after a console
    /// call, called from the page's script `inline#1`: the error's frames
    /// and whether it is located, and the console call's position.
    fn eval_declared_throw(declare: &str, call: &str) -> (Vec<ScriptPosition>, bool, Option<ScriptPosition>) {
        let mut runtime = JsRuntime::new().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        runtime.set_console_handler(Box::new(move |_level, _msg, at, _stack| sink.lock().unwrap().push(at.cloned())));
        runtime.set_error_reports(true, false);
        let body = "{ console.log(\"c\"); throw new Error(\"x\"); }";
        let script = format!("1;\neval('{}');\n{call};", declare.replace("BODY", body));
        assert!(runtime.evaluate_script_named(&script, "inline#1").is_err());
        let reports = runtime.take_error_reports();
        assert_eq!(reports.len(), 1, "{script}: {reports:?}");
        let console = seen.lock().unwrap().clone();
        assert_eq!(console.len(), 1, "{script}");
        (reports[0].frames.clone(), reports[0].located, console[0].clone())
    }

    /// A function's name is the page's (a declaration, a literal or
    /// computed key, `Object.defineProperty(f, 'name')`): whether its error
    /// and console call have a place, and which, never depends on it. A
    /// function `eval` code declared has no script of its own whatever it
    /// is called, so neither is given its caller's position.
    #[test]
    fn a_page_chosen_function_name_never_decides_a_place() {
        let ordinary = eval_declared_throw("function gg() BODY", "gg()");
        assert_eq!(ordinary, (vec![ScriptPosition { path: "inline#1".into(), line: 3, column: 3 }], false, None));
        for (declare, call) in [
            ("function anonymous() BODY", "anonymous()"),
            ("var o = { \"f eval at g\": function () BODY }", "o[\"f eval at g\"]()"),
            ("var o = { \"<eval>\": function () BODY }", "o[\"<eval>\"]()"),
            ("var o = { [\"<e\" + \"val>\"]: function () BODY }", "o[\"<eval>\"]()"),
            ("var o = { [\"anony\" + \"mous\"]: function () BODY }", "o.anonymous()"),
            ("function h() BODY Object.defineProperty(h, \"name\", { value: \"<eval>\" })", "h()"),
            ("function h() BODY Object.defineProperty(h, \"name\", { value: \"anonymous\" })", "h()"),
        ] {
            let (frames, located, console) = eval_declared_throw(declare, call);
            assert_eq!((frames.len(), located, console), (1, false, None), "{declare}");
            assert_eq!((frames[0].path.as_str(), frames[0].line), ("inline#1", 3), "{declare}");
        }
    }

    /// The same names on functions a page script declared: located where
    /// they throw, like any other.
    #[test]
    fn a_page_function_named_like_engine_code_is_located_where_it_throws() {
        for (declare, call) in [
            ("function gg() BODY", "gg()"),
            ("function anonymous() BODY", "anonymous()"),
            ("var o = { \"f eval at g\": function () BODY }", "o[\"f eval at g\"]()"),
            ("var o = { \"<eval>\": function () BODY }", "o[\"<eval>\"]()"),
            ("function h() BODY Object.defineProperty(h, \"name\", { value: \"<eval>\" })", "h()"),
        ] {
            let mut runtime = JsRuntime::new().unwrap();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let sink = seen.clone();
            runtime.set_console_handler(Box::new(move |_level, _msg, at, _stack| sink.lock().unwrap().push(at.cloned())));
            runtime.set_error_reports(true, false);
            let body = "{\nconsole.log('c');\n  throw new Error('x'); }";
            let script = format!("{};\n{call};", declare.replace("BODY", body));
            assert!(runtime.evaluate_script_named(&script, "inline#1").is_err());
            let reports = runtime.take_error_reports();
            assert!(reports[0].located, "{declare}: {reports:?}");
            assert_eq!(reports[0].frames[0], ScriptPosition { path: "inline#1".into(), line: 3, column: 9 }, "{declare}");
            let console = seen.lock().unwrap().clone();
            assert_eq!(console, vec![Some(ScriptPosition { path: "inline#1".into(), line: 2, column: 12 })], "{declare}");
        }
    }

    /// `eval` code and a function built by `new Function` are in no script
    /// of their own: no place, never their caller's.
    #[test]
    fn eval_and_new_function_code_have_no_place() {
        for script in ["1;\neval('console.log(1); null.q');", "1;\nvar f = new Function('console.log(1); null.q');\nf();"] {
            let mut runtime = JsRuntime::new().unwrap();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let sink = seen.clone();
            runtime.set_console_handler(Box::new(move |_level, _msg, at, _stack| sink.lock().unwrap().push(at.cloned())));
            runtime.set_error_reports(true, false);
            assert!(runtime.evaluate_script_named(script, "inline#1").is_err());
            let reports = runtime.take_error_reports();
            assert_eq!(reports.len(), 1, "{script}");
            assert!(!reports[0].located, "{script}: {reports:?}");
            assert_eq!(reports[0].frames.first().map(|f| f.line), Some(2 + script.matches("new Function").count() as u32), "{script}");
            assert_eq!(seen.lock().unwrap().clone(), vec![None], "{script}");
        }
    }

    /// The embedder's own scripts are passed over by where they are, not
    /// by what their functions are called: an error a function of theirs
    /// throws is placed at the page's call, whatever the function's name.
    #[test]
    fn the_embedders_own_frames_are_passed_over_whatever_their_name() {
        for name in ["glueThrow", "anonymous"] {
            let mut runtime = JsRuntime::new().unwrap();
            runtime
                .evaluate_with_host(&format!("globalThis.{name}Fn = function {name}() {{ throw new TypeError('g'); }};"))
                .unwrap();
            runtime.evaluate_script("globalThis.pathlessFn = function anonymous() { null.q; };").unwrap();
            runtime.set_error_reports(true, false);
            for callee in [format!("{name}Fn"), "pathlessFn".to_string()] {
                assert!(runtime.evaluate_script_named(&format!("1;\n  {callee}();"), "inline#1").is_err());
                let reports = runtime.take_error_reports();
                assert!(reports[0].located, "{name} {callee}: {reports:?}");
                assert_eq!((reports[0].frames[0].line, reports[0].frames[0].column), (2, 3 + callee.len() as u32), "{callee}");
            }
        }
    }

    /// An error's message is text page script can choose (a property key in
    /// a native error's message): a position or frame line in it is never
    /// taken for the engine's.
    #[test]
    fn a_position_in_an_errors_message_is_never_its_place() {
        use boa_engine::{JsError as BoaError, JsNativeError};
        let mut runtime = JsRuntime::new().unwrap();
        runtime.set_error_reports(true, false);
        runtime.evaluate_script_named("1;", "inline#1").unwrap();
        for message in ["cannot redefine property: k (inline#1:9:9)", "k\n    at q (inline#1:9:9)", "k\n    at q (inline#1:9:9)\nz"] {
            let error = BoaError::from(JsNativeError::typ().with_message(message));
            let report = runtime.diag.describe_error(&error, &mut runtime.context);
            assert_eq!((report.frames, report.located), (Vec::new(), false), "{message}");
        }
    }

    /// Thirty recursion stops, twenty setter stops and thirty interrupt
    /// stops in one runtime, then a recursion that only fits if every stop
    /// gave the frames and the host depth back.
    #[test]
    fn uncatchable_stops_do_not_leak_recursion_depth() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime.context.runtime_limits_mut().set_recursion_limit(40);
        for _ in 0..30 {
            assert!(
                runtime
                    .evaluate_script("function blow(n) { blow(n - 1); } blow(0);")
                    .is_err()
            );
        }
        runtime.context.runtime_limits_mut().set_recursion_limit(80);
        let shallow = runtime
            .evaluate_script("function f(n) { return n <= 0 ? 7 : f(n - 1); } f(50)")
            .unwrap();
        assert!(matches!(shallow, JsValue::Number(n) if n == 7.0));

        runtime.context.runtime_limits_mut().set_recursion_limit(8192);
        runtime.context.runtime_limits_mut().set_host_recursion_limit(12);
        for _ in 0..20 {
            assert!(
                runtime
                    .evaluate_script("var obj = { set x(v) { this.x = v; } }; obj.x = 1;")
                    .is_err()
            );
        }
        runtime.context.runtime_limits_mut().set_host_recursion_limit(15);
        let setters = runtime
            .evaluate_script(
                "var n = 0; var obj = { set x(v) { n++; if (n < 8) this.x = v; } }; obj.x = 1; n",
            )
            .unwrap();
        assert!(matches!(setters, JsValue::Number(n) if n == 8.0));

        // A climb through 256 records the setter once, with the name on the
        // stack, and does not log that threshold again before it returns.
        {
            use std::sync::{Mutex, OnceLock};
            fn lines() -> &'static Mutex<Vec<String>> {
                static LINES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
                LINES.get_or_init(|| Mutex::new(Vec::new()))
            }
            fn hook(depth: usize, histogram: &str, frames: &str) {
                lines()
                    .lock()
                    .unwrap()
                    .push(format!("depth={depth} histogram={histogram} frames={frames}"));
            }
            struct Disarm;
            impl Drop for Disarm {
                fn drop(&mut self) {
                    set_host_stack_armed(false);
                    set_host_stack_diag(None);
                    set_host_stack_first_mark(None);
                }
            }
            let _disarm = Disarm;
            lines().lock().unwrap().clear();
            // A debug native stack overflows before a climb of 256. The
            // marks in a live run stay 256/512/1000; this only moves the first.
            set_host_stack_first_mark(Some(4));
            runtime
                .context
                .runtime_limits_mut()
                .set_host_recursion_limit(1024);
            set_host_stack_diag(Some(hook));
            set_host_stack_armed(true);
            let climbed = runtime
                .evaluate_script(
                    "var n = 0; var obj = { set x(v) { n++; if (n < 6) this.x = v; } }; obj.x = 1; n",
                )
                .unwrap();
            assert!(matches!(climbed, JsValue::Number(n) if n == 6.0));
            let logged = lines().lock().unwrap().clone();
            assert_eq!(logged.len(), 1, "{logged:?}");
            assert!(logged[0].starts_with("depth=4 "), "{}", logged[0]);
            assert!(logged[0].contains("histogram=set x=4"), "{}", logged[0]);
            assert!(logged[0].contains("set x > set x"), "{}", logged[0]);

            // Shallow native-to-JS calls never reach a mark, so no name is
            // formatted for them: the recorder keeps the function and names it
            // only when a mark is crossed (HOST-STACK-LAZY; formatting each
            // entered function's name cost 5% of JetStream raytrace with the
            // console log on).
            let before = boa_engine::host_stack::names_formatted();
            let shallow = runtime
                .evaluate_script(
                    "var s = 0; var a = [1, 2, 3, 4]; \
                     for (var i = 0; i < 500; i++) { a.forEach(function add(v) { s += v; }); } s",
                )
                .unwrap();
            assert!(matches!(shallow, JsValue::Number(n) if n == 5000.0));
            assert_eq!(
                boa_engine::host_stack::names_formatted() - before,
                0,
                "2000 shallow host calls formatted names"
            );
        }

        let word = Arc::new(AtomicU64::new(0));
        runtime.context.set_interrupt_word(Some(word.clone()));
        runtime.context.set_interrupt_turn(7);
        let flag = word.clone();
        runtime
            .register_host_function(
                "arm",
                0,
                Box::new(move |_| {
                    flag.store(7, Ordering::Relaxed);
                    JsValue::Undefined
                }),
            )
            .unwrap();
        runtime.context.runtime_limits_mut().set_recursion_limit(80);
        runtime.context.runtime_limits_mut().set_host_recursion_limit(1024);
        let dive = "function dive(n) { if (n === 15) arm(); if (n > 0) dive(n - 1); } dive(30);";
        for _ in 0..30 {
            word.store(0, Ordering::Relaxed);
            assert!(runtime.evaluate_script(dive).is_err());
        }
        word.store(0, Ordering::Relaxed);
        let after = runtime
            .evaluate_script("function g(n) { return n <= 0 ? 7 : g(n - 1); } g(50)")
            .unwrap();
        assert!(matches!(after, JsValue::Number(n) if n == 7.0));
    }

    /// A promise job calls the host, and the host queues another job and
    /// asks for a checkpoint. That checkpoint is already running, so the
    /// inner job waits until the host has returned.
    #[test]
    fn a_nested_microtask_checkpoint_does_not_reenter() {
        let mut runtime = JsRuntime::new().unwrap();
        let saw = std::rc::Rc::new(std::cell::Cell::new(false));
        let saw_in_host = saw.clone();
        // SAFETY: the closure captures an `Rc<Cell<bool>>`, which holds no
        // GC-managed data.
        let native = unsafe {
            boa_engine::NativeFunction::from_closure(move |_this, _args, context| {
                context.eval(boa_engine::Source::from_bytes(
                    "Promise.resolve().then(function () { globalThis.__inner = true; });",
                ))?;
                context.run_jobs()?;
                let inner = context.eval(boa_engine::Source::from_bytes("globalThis.__inner === true"))?;
                saw_in_host.set(inner.as_boolean() == Some(true));
                Ok(boa_engine::JsValue::undefined())
            })
        };
        runtime
            .context
            .register_global_callable(boa_engine::js_string!("hostNest"), 0, native)
            .unwrap();
        runtime
            .evaluate_script(
                "globalThis.__inner = false; Promise.resolve().then(function () { hostNest(); });",
            )
            .unwrap();
        assert!(!saw.get(), "the nested checkpoint ran the inner job");
        let inner = runtime.evaluate_script("globalThis.__inner").unwrap();
        assert!(matches!(inner, JsValue::Boolean(true)));
    }

    /// The default limits fit a setter chain and a pure call that Boa's 512,
    /// counted twice for each host callback, rejected. The setter chain
    /// re-enters the VM on the native stack: the default test thread is 2MB
    /// and overflows near 270 of those, so this runs on an 8MB thread, the
    /// size of the main thread page script uses.
    #[test]
    fn a_deep_setter_chain_and_call_fit_the_default_recursion_limit() {
        std::thread::Builder::new()
            .name("setter-depth".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                // The budget a script thread gives itself (half its stack, as
                // `spawn_script_thread`): without it the turn gets Boa's 1 MiB, which 400
                // links overflow in a non-incremental debug build (CI).
                set_thread_native_stack_budget(Some(4 * 1024 * 1024));
                let mut runtime = JsRuntime::new().unwrap();
                let setters = runtime
                    .evaluate_script(
                        "var n = 0; var obj = { set x(v) { n++; if (n < 400) this.x = v; } }; obj.x = 1; n",
                    )
                    .unwrap();
                assert!(matches!(setters, JsValue::Number(n) if n == 400.0), "{setters:?}");
                let calls = runtime
                    .evaluate_script("function f(n) { return n <= 0 ? 0 : f(n - 1); } f(1000)")
                    .unwrap();
                assert!(matches!(calls, JsValue::Number(n) if n == 0.0), "{calls:?}");
            })
            .expect("spawn")
            .join()
            .expect("setter depth");
    }

    /// A setter chain past what an 8MB stack holds runs on a script thread.
    /// Each link re-enters the VM on the native stack (about 7KB a link in
    /// a debug build), so 1500 links overflow 2MB and 8MB but fit 16MB. The
    /// host limit is raised for this runtime only so the stack, not the
    /// limit, is what the chain meets.
    #[test]
    fn a_script_thread_holds_a_setter_chain_deeper_than_8mb() {
        spawn_script_thread("deep-setters", || {
            let mut runtime = JsRuntime::new().unwrap();
            runtime.context.runtime_limits_mut().set_host_recursion_limit(2048);
            let setters = runtime
                .evaluate_script(
                    "var n = 0; var obj = { set x(v) { n++; if (n < 1500) this.x = v; } }; obj.x = 1; n",
                )
                .unwrap();
            assert!(matches!(setters, JsValue::Number(n) if n == 1500.0), "{setters:?}");
        })
        .expect("spawn")
        .join()
        .expect("deep setter chain");
    }

    #[test]
    fn the_recursion_log_names_the_depth_and_the_configured_limit() {
        let mut runtime = JsRuntime::new().unwrap();
        runtime
            .evaluate_script("function f(n) { return n <= 0 ? 0 : f(n - 1); } f(20)")
            .unwrap();
        let line = recursion_depth_log();
        assert!(line.contains("depth="), "{line}");
        assert!(line.contains("recursion_limit=8192"), "{line}");
        assert!(line.contains("host_limit=1024"), "{line}");
        let max = line
            .split("max_depth=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0);
        assert!(max >= 20, "{line}");
        let attribution = interrupt_attribution();
        assert!(attribution.contains(&line), "{attribution}");
    }

    /// The interrupt hook has no context, so the sample is the thread's: the last check of any
    /// runtime on this thread. Holding it in each VM (RECURSION-SAMPLE) must keep that.
    #[test]
    fn the_recursion_log_is_the_last_check_on_the_thread_whichever_runtime_made_it() {
        let mut first = JsRuntime::new().unwrap();
        first.context.runtime_limits_mut().set_recursion_limit(3000);
        let mut second = JsRuntime::new().unwrap();
        second.context.runtime_limits_mut().set_recursion_limit(4000);
        let recurse = "function f(n) { return n <= 0 ? 0 : f(n - 1); } f(5)";
        first.evaluate_script(recurse).unwrap();
        assert!(recursion_depth_log().contains("recursion_limit=3000"), "{}", recursion_depth_log());
        second.evaluate_script(recurse).unwrap();
        assert!(recursion_depth_log().contains("recursion_limit=4000"), "{}", recursion_depth_log());
        first.evaluate_script(recurse).unwrap();
        assert!(recursion_depth_log().contains("recursion_limit=3000"), "{}", recursion_depth_log());
    }
}

#[cfg(all(test, feature = "boa"))]
mod pixel_slot_tests {
    use super::*;

    fn text(runtime: &mut JsRuntime, body: &str) -> String {
        match runtime.evaluate_with_host(body).unwrap() {
            JsValue::String(s) => s,
            other => panic!("{body} evaluated to {other:?}"),
        }
    }

    /// `pixelsOut` makes the realm's own `Uint8ClampedArray` of exactly the
    /// length asked for, from the slot when the slot holds that many bytes,
    /// and empties the slot; it takes a whole number in range and nothing
    /// else, whatever the page did to the global or its prototype.
    #[test]
    fn pixels_out_hands_the_slots_bytes_once_as_the_realms_own_array() {
        let mut runtime = JsRuntime::new().unwrap();
        let slot = runtime.pixel_slot();
        runtime
            .evaluate_script(
                "var Real = Uint8ClampedArray, ran = 0; Uint8ClampedArray = function () { ran++; }; \
                 Real.prototype.constructor = function () { ran++; }; \
                 Object.defineProperty(Real, Symbol.species, { get: function () { ran++; return Array; } });",
            )
            .unwrap();
        slot.put(vec![1, 2, 3, 250]);
        assert_eq!(
            text(&mut runtime, "var a = __rk.pixelsOut(4, false); return [a instanceof Real, Object.getPrototypeOf(a) === Real.prototype, a[0], a[1], a[2], a[3], a.length, ran].join();"),
            "true,true,1,2,3,250,4,0"
        );
        assert!(slot.take().is_none(), "the slot is emptied");
        // Nothing left, another length, or `fresh`: zeros, and the slot is emptied.
        assert_eq!(text(&mut runtime, "var a = __rk.pixelsOut(4, false); return [a[0], a[3], a.length].join();"), "0,0,4");
        slot.put(vec![9; 8]);
        assert_eq!(text(&mut runtime, "var a = __rk.pixelsOut(4, false); return [a[0], a.length].join();"), "0,4");
        assert!(slot.take().is_none());
        slot.put(vec![9; 4]);
        assert_eq!(text(&mut runtime, "var a = __rk.pixelsOut(4, true); return [a[0], a.length].join();"), "0,4");
        assert!(slot.take().is_none());
        assert_eq!(text(&mut runtime, "return String(__rk.pixelsOut(0, true).length);"), "0");
        for bad in ["-1", "1.5", "NaN", "Infinity", "'4'", "{ valueOf: function () { ran++; return 4; } }", "undefined", "16384 * 16384 * 4 + 1"] {
            slot.put(vec![9; 4]);
            assert_eq!(
                text(&mut runtime, &format!("try {{ __rk.pixelsOut({bad}, false); return 'made'; }} catch (e) {{ return e.name + ' ' + ran; }}")),
                "RangeError 0",
                "{bad}"
            );
            assert!(slot.take().is_none(), "{bad}: the slot is emptied");
        }
    }

    /// `pixelsIn` answers for a `Uint8ClampedArray` on a live buffer only,
    /// reads no property of what it is given, and leaves a copy of exactly
    /// the array's own bytes in the slot when asked to.
    #[test]
    fn pixels_in_reads_a_clamped_arrays_own_bytes_and_nothing_else() {
        let mut runtime = JsRuntime::new().unwrap();
        let slot = runtime.pixel_slot();
        runtime
            .evaluate_script(
                "var ran = 0, proto = Object.getPrototypeOf(Uint8ClampedArray.prototype); \
                 ['length', 'byteLength', 'byteOffset', 'buffer'].forEach(function (k) { Object.defineProperty(proto, k, { get: function () { ran++; return 1; }, configurable: true }); }); \
                 var whole = new Uint8ClampedArray([5, 6, 7, 8]), base = new ArrayBuffer(8), part = new Uint8ClampedArray(base, 2, 4); \
                 new Uint8Array(base).set([0, 1, 2, 3, 4, 5, 6, 7]);",
            )
            .unwrap();
        assert_eq!(text(&mut runtime, "return [__rk.pixelsIn(whole, false), ran].join();"), "4,0");
        assert!(slot.take().is_none(), "nothing is kept unless asked");
        assert_eq!(text(&mut runtime, "return [__rk.pixelsIn(whole, true), ran].join();"), "4,0");
        assert_eq!(slot.take(), Some(vec![5, 6, 7, 8]));
        assert_eq!(text(&mut runtime, "return [__rk.pixelsIn(part, true), ran].join();"), "4,0");
        assert_eq!(slot.take(), Some(vec![2, 3, 4, 5]), "a view's own part of its buffer");
        for other in [
            "new Uint8Array(4)", "new Int8Array(4)", "new ArrayBuffer(4)", "new DataView(new ArrayBuffer(4))", "[1, 2, 3, 4]", "'abcd'", "4", "null", "undefined",
            "Object.create(whole)", "new Proxy(whole, {})", "{ length: 4, get buffer() { ran++; return whole.buffer; } }",
        ] {
            assert_eq!(text(&mut runtime, &format!("return [__rk.pixelsIn({other}, true), ran].join();")), "-2,0", "{other}");
            assert!(slot.take().is_none(), "{other}");
        }
        assert_eq!(
            text(&mut runtime, "var left = new ArrayBuffer(4), gone = new Uint8ClampedArray(left); left.transfer(); return [__rk.pixelsIn(gone, true), ran].join();"),
            "-1,0"
        );
        assert!(slot.take().is_none());
    }
}
