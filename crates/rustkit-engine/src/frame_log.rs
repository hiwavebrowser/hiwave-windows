//! SCROLL-LAG phase 1: the frame log. `HIWAVE_FRAME_LOG=1` writes one JSON line per presented
//! frame to `~/Library/Logs/hiwave/frames-<local time>.jsonl` (`HIWAVE_FRAME_LOG_DIR` names another
//! directory). `tools/frames/summarize.py` reads it; `docs/diagnostics/FRAME_LOG.md` says how to
//! run it.
//!
//! A frame has two sides, which can run on two threads:
//!
//! - **The page side** ([`take_page_work`], when `Engine::render` builds a commit): the input the
//!   frame answers (a wheel or trackpad step: delta and phase), and what the page thread spent
//!   since its last commit, by phase: event dispatch (time inside the input handlers that no other
//!   phase claims: routing, hit tests), script, style (RustKit computes style and builds
//!   boxes in one walk), layout and paint (the display list). With its work counters: elements
//!   restyled, boxes laid out, display items, layout passes, style builds and full box-tree
//!   rebuilds. The times are the W-gate stage timers' running totals ([`crate::frame_stages`]), so
//!   the log adds no clock of its own to the page.
//! - **The presenter's side** (`Presenter::present`): the renderer's execute with its image
//!   uploads ("raster") and the present, on the thread that draws (the window thread with
//!   `HIWAVE_CONTENT_THREAD=1`, else the same one); and the surface acquire before them
//!   (`acquire_wait_ms`), a wait for a drawable, not work: vsync pacing or GPU backpressure.
//!
//! The page side rides the commit to the presenter, which writes the line when it draws it. A
//! frame drawn again without a new commit (a resize, the one-second refresh) is a line with
//! `new: false` and no page side. A commit takes what its thread did since the thread's previous
//! commit, whichever view the work was for: with the content thread off the app's own views (role
//! `chrome`) share the thread, so work lands in the frame of whichever view commits next, usually
//! the view it was for.
//!
//! `frame_ms` is the frame's work, the phases summed; `interval_ms` the time since the view's last
//! presented frame; `input_wait_ms` how long the input waited for its frame (from its arrival to
//! the commit, less every phase and the handlers' time: latency, not work, outside `frame_ms`);
//! `acquire_wait_ms` the presenter's wait for its drawable, also outside `frame_ms`:
//! `get_current_texture` blocks until the next vsync frees one (a page that keeps up at 60 fps
//! waits most of each 16.7 ms there), and on Metal also while earlier frames' GPU work holds every
//! drawable (GPU backpressure: `summarize.py` flags a wait over one vsync interval). Frames over 16.7 ms and over 50 ms of work are marked.
//!
//! Off (the default), every hook is one cached flag test: no clock is read, nothing is formatted,
//! no file is made. On, the drawing thread formats its line and hands it to a writer thread over a
//! bounded queue ([`QUEUE_LINES`]); it never waits for the file. A full queue drops the line and
//! counts it (`{"dropped_lines": n}` in the file, [`dropped_lines`]). The writer opens the file
//! with the first line and flushes whenever nothing more is queued; at app exit [`flush_on_exit`]
//! waits for it (at most 200 ms). A process killed loses at most the lines still in flight.
//! The file stops at [`MAX_FILE_BYTES`] with a last `truncated` line.
//! URLs lose their query and fragment, as everywhere devtools writes one.

use std::cell::Cell;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{
    sync_channel, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError,
};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use url::Url;

use crate::frame_stages::{frame_stage_totals, FrameStageTotals};
use crate::work_counters::{engine_counts, EngineCounts};

/// The file stops growing here.
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Lines held before a write reaches the file, at most.
const FLUSH_LINES: usize = 256;
/// Time a line waits in the buffer, at most (when another line comes).
const FLUSH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
/// The long-frame marks, in ms of work.
pub const LONG_FRAME_MS: f64 = 16.7;
pub const VERY_LONG_FRAME_MS: f64 = 50.0;

/// The input a frame answered: a wheel or trackpad step (`kind` `wheel`, `trackpad`), or a scroll
/// by keys or the scrollbar (`scroll`). Several steps before one frame are summed (`events`).
#[derive(Debug, Clone, PartialEq)]
pub struct InputNote {
    pub kind: &'static str,
    pub dx: f32,
    pub dy: f32,
    /// `began` (a gesture's first step), `changed` (a later step), `none` (a mouse wheel's notch
    /// or a key).
    pub phase: &'static str,
    pub events: u32,
}

/// The page side of a frame ([`take_page_work`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PageWork {
    pub thread: String,
    pub view: u64,
    /// `page`, or `chrome` for the app's own views.
    pub role: &'static str,
    pub url: String,
    pub input: Option<InputNote>,
    /// From the input's arrival to the commit, less every phase and the handlers' own time: how
    /// long the input waited for its frame. Latency, not work: outside `frame_ms`.
    pub input_wait_ms: Option<f64>,
    pub dispatch_ms: f64,
    pub script_ms: f64,
    pub style_ms: f64,
    pub layout_ms: f64,
    pub paint_ms: f64,
    pub elements_restyled: u64,
    pub boxes_laid_out: u64,
    pub display_items: u64,
    pub layout_passes: u64,
    pub style_builds: u64,
    pub full_rebuilds: u64,
}

impl PageWork {
    /// `older`, a frame the window skipped (a newer commit replaced it undrawn), is this frame's
    /// work too: its phases and counters add in, and its input leads.
    pub(crate) fn absorb(&mut self, older: &PageWork) {
        self.dispatch_ms += older.dispatch_ms;
        // The skipped frame's input arrived first: its wait is the longer one.
        self.input_wait_ms = match (self.input_wait_ms, older.input_wait_ms) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        self.script_ms += older.script_ms;
        self.style_ms += older.style_ms;
        self.layout_ms += older.layout_ms;
        self.paint_ms += older.paint_ms;
        self.elements_restyled += older.elements_restyled;
        self.boxes_laid_out += older.boxes_laid_out;
        self.display_items += older.display_items;
        self.layout_passes += older.layout_passes;
        self.style_builds += older.style_builds;
        self.full_rebuilds += older.full_rebuilds;
        match (&mut self.input, &older.input) {
            (Some(mine), Some(theirs)) => {
                mine.dx += theirs.dx;
                mine.dy += theirs.dy;
                mine.events += theirs.events;
                if theirs.phase == "began" {
                    mine.phase = "began";
                }
            }
            (None, Some(theirs)) => self.input = Some(theirs.clone()),
            _ => {}
        }
    }
}

/// The presenter's side of a frame.
#[derive(Debug, Clone, PartialEq)]
pub struct PresentWork {
    pub thread: String,
    /// The surface acquire: waiting for a drawable (vsync pacing or GPU backpressure). Not work:
    /// outside `frame_ms`.
    pub acquire_wait_ms: f64,
    pub raster_ms: f64,
    pub present_ms: f64,
    pub commands: u64,
    pub culled: u64,
    /// Commands skipped in runs before the renderer walks individual commands.
    pub indexed_skipped: u64,
    pub index_rebuilt: bool,
    /// Extra walks after a glyph atlas reset and whether the renderer fell
    /// back to submitting one pass at a time.
    pub rebuilds: u64,
    pub per_pass: bool,
    pub quads: u64,
    /// Draw calls issued (SCROLL-LAG-2 A2b).
    pub draws: u64,
    /// Gradients baked into textures this frame, and the time the bakes took.
    pub gradient_bakes: u64,
    pub gradient_bake_ms: f64,
}

/// `HIWAVE_FRAME_LOG=1` (or true/on/yes), read once per process.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    let on = *ON.get_or_init(|| {
        matches!(
            std::env::var("HIWAVE_FRAME_LOG").ok().as_deref(),
            Some("1" | "true" | "on" | "yes")
        )
    });
    #[cfg(test)]
    let on = test_sink::forced().unwrap_or(on);
    on
}

/// Milliseconds since the log's first use in this process (monotonic).
fn now_ms() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

fn thread_name() -> String {
    std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string()
}

/// What the page thread had done at its last commit.
#[derive(Clone, Copy)]
struct PageMark {
    stages: FrameStageTotals,
    counts: EngineCounts,
}

/// The input the next commit answers, and when it arrived (for `input_wait_ms`).
struct Pending {
    note: InputNote,
    at: Instant,
    stages: FrameStageTotals,
}

thread_local! {
    static LAST: Cell<Option<PageMark>> = const { Cell::new(None) };
    static PENDING: std::cell::RefCell<Option<Pending>> = const { std::cell::RefCell::new(None) };
    /// The outermost input handler running on this thread: when its open segment began, and the
    /// stage totals then. Dispatch is the time inside handlers that no stage claims.
    static SCOPE: Cell<Option<(Instant, FrameStageTotals)>> = const { Cell::new(None) };
    static SCOPE_DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Dispatch time not yet given to a commit.
    static DISPATCH_MS: Cell<f64> = const { Cell::new(0.0) };
}

/// The stage time in `d` that is a phase of its own: the page's stages and the presenter's
/// (which run on this thread with the content thread off, and are logged as the frame's
/// acquire wait, raster and present).
fn claimed_ms(d: &FrameStageTotals) -> f64 {
    d.script_ms
        + d.build_ms
        + d.layout_ms
        + d.display_list_ms
        + d.svg_ms
        + d.snapshot_ms
        + d.acquire_ms
        + d.execute_ms
        + d.present_ms
}

/// Close the open segment of the running handler at `now`: its unclaimed time is dispatch.
fn close_segment(now: Instant, totals: FrameStageTotals) {
    if let Some((start, before)) = SCOPE.with(Cell::get) {
        let ms = now.saturating_duration_since(start).as_secs_f64() * 1000.0
            - claimed_ms(&totals.since(&before));
        DISPATCH_MS.with(|d| d.set(d.get() + ms.max(0.0)));
    }
}

/// An input handler running (`Engine::wheel_phase_at`, `Engine::scroll_view`): dispatch is timed
/// from here until it is dropped, less every stage inside it. Nested handlers count once.
pub(crate) struct InputScope(());

fn open_scope() -> InputScope {
    let depth = SCOPE_DEPTH.with(|d| {
        d.set(d.get() + 1);
        d.get()
    });
    if depth == 1 {
        SCOPE.with(|s| s.set(Some((Instant::now(), frame_stage_totals()))));
    }
    InputScope(())
}

impl Drop for InputScope {
    fn drop(&mut self) {
        let depth = SCOPE_DEPTH.with(|d| {
            d.set(d.get().saturating_sub(1));
            d.get()
        });
        if depth == 0 {
            close_segment(Instant::now(), frame_stage_totals());
            SCOPE.with(|s| s.set(None));
        }
    }
}

fn note(kind: &'static str, dx: f32, dy: f32, phase: &'static str) {
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        match p.as_mut() {
            Some(pending) => {
                pending.note.dx += dx;
                pending.note.dy += dy;
                pending.note.events += 1;
                // A gesture's `began` stays the frame's phase.
                if pending.note.phase != "began" {
                    pending.note.phase = phase;
                }
            }
            None => {
                *p = Some(Pending {
                    note: InputNote {
                        kind,
                        dx,
                        dy,
                        phase,
                        events: 1,
                    },
                    at: Instant::now(),
                    stages: frame_stage_totals(),
                })
            }
        }
    });
}

/// A wheel step reached the engine (`Engine::wheel_phase_at`): `gesture` is a trackpad's (a step
/// of a phased gesture), `began` its first step. Keep the scope for the handler's length.
pub(crate) fn note_wheel(dx: f32, dy: f32, gesture: bool, began: bool) -> Option<InputScope> {
    if !enabled() {
        return None;
    }
    let phase = match (gesture, began) {
        (_, true) => "began",
        (true, false) => "changed",
        (false, false) => "none",
    };
    note(if gesture { "trackpad" } else { "wheel" }, dx, dy, phase);
    Some(open_scope())
}

/// A scroll by keys or the scrollbar (`Engine::scroll_view`; a wheel before it has noted the
/// input already). Keep the scope for the handler's length.
pub(crate) fn note_scroll(dx: f32, dy: f32) -> Option<InputScope> {
    if !enabled() {
        return None;
    }
    if PENDING.with(|p| p.borrow().is_none()) {
        note("scroll", dx, dy, "none");
    }
    Some(open_scope())
}

fn brief(url: &Url) -> String {
    let mut url = url.clone();
    url.set_query(None);
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.to_string()
}

/// The page side of the commit being built for `view` on this thread: what the thread did since
/// its last commit, and the input it took. `None` with the log off.
pub(crate) fn take_page_work(
    view: u64,
    chrome: bool,
    url: Option<&Url>,
) -> Option<std::sync::Arc<PageWork>> {
    if !enabled() {
        return None;
    }
    let now = Instant::now();
    let stages = frame_stage_totals();
    let counts = engine_counts();
    let last = LAST.with(|l| l.replace(Some(PageMark { stages, counts })));
    let (d, c) = match last {
        Some(last) => (stages.since(&last.stages), counts.since(&last.counts)),
        // The thread's first commit: everything so far (the load's work).
        None => (stages, counts),
    };
    // A handler still running (a scroll draws inside its wheel's handler): its time so far is this
    // frame's dispatch, and the rest of it the next frame's.
    if SCOPE.with(Cell::get).is_some() {
        close_segment(now, stages);
        SCOPE.with(|s| s.set(Some((now, stages))));
    }
    let dispatch_ms = DISPATCH_MS.with(|d| d.replace(0.0));
    let pending = PENDING.with(|p| p.borrow_mut().take());
    // From the input to this commit: what no phase and no handler claims is waiting.
    let input_wait_ms = pending.as_ref().map(|p| {
        let total = now.saturating_duration_since(p.at).as_secs_f64() * 1000.0;
        (total - claimed_ms(&stages.since(&p.stages)) - dispatch_ms).max(0.0)
    });
    Some(std::sync::Arc::new(PageWork {
        thread: thread_name(),
        view,
        role: if chrome { "chrome" } else { "page" },
        url: url.map(brief).unwrap_or_default(),
        input: pending.map(|p| p.note),
        input_wait_ms,
        dispatch_ms,
        script_ms: d.script_ms.max(0.0),
        style_ms: (d.build_ms + d.svg_ms).max(0.0),
        layout_ms: (d.layout_ms + d.snapshot_ms).max(0.0),
        paint_ms: d.display_list_ms.max(0.0),
        elements_restyled: c.elements_restyled,
        boxes_laid_out: c.boxes_laid_out,
        display_items: c.display_items,
        layout_passes: c.layout_passes,
        style_builds: c.style_recalcs,
        full_rebuilds: c.full_builds,
    }))
}

/// Window-only draws must not appear as extra page-thread work in scroll traces.
pub(crate) fn window_scroll(frame: &mut crate::FrameCommit, (dx, dy): (f32, f32), began: bool, at: Instant) {
    if !enabled() {
        return;
    }
    let _scope = note_wheel(dx, dy, true, began);
    if let Some(mut work) = take_page_work(frame.visit.view, false, None) {
        let w = std::sync::Arc::make_mut(&mut work);
        w.role = "window-scroll";
        w.url = frame.visit.host.to_string();
        w.input_wait_ms = Some(at.elapsed().as_secs_f64() * 1000.0);
        if let Some(older) = frame.page_work.take() {
            w.absorb(&older);
        }
        frame.page_work = Some(work);
    }
}

/// The presenter's clock and stage totals before a draw; [`present_done`] takes the difference.
pub(crate) struct PresentStart {
    stages: FrameStageTotals,
}

pub(crate) fn present_start() -> Option<PresentStart> {
    enabled().then(|| PresentStart {
        stages: frame_stage_totals(),
    })
}

pub(crate) fn present_done(
    start: PresentStart,
    stats: rustkit_renderer::FrameStats,
) -> PresentWork {
    let d = frame_stage_totals().since(&start.stages);
    PresentWork {
        thread: thread_name(),
        acquire_wait_ms: d.acquire_ms.max(0.0),
        raster_ms: d.execute_ms.max(0.0),
        present_ms: d.present_ms.max(0.0),
        commands: stats.commands,
        culled: stats.culled,
        indexed_skipped: stats.indexed_skipped,
        index_rebuilt: stats.index_rebuilt,
        rebuilds: stats.rebuilds,
        per_pass: stats.per_pass,
        quads: stats.quads,
        draws: stats.draws,
        gradient_bakes: stats.gradient_bakes,
        gradient_bake_ms: stats.gradient_bake_ns as f64 / 1e6,
    }
}

fn round3(ms: f64) -> f64 {
    (ms * 1000.0).round() / 1000.0
}

/// One frame's line (module docs). `page` is `None` for a redraw of a frame already shown.
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame_line(
    t_ms: f64,
    interval_ms: f64,
    view: u64,
    nav: u64,
    generation: u64,
    new: bool,
    page: Option<&PageWork>,
    present: &PresentWork,
    input_to_present_ms: Option<f64>,
) -> String {
    let p = |f: fn(&PageWork) -> f64| page.map_or(0.0, f);
    let phases = [
        ("dispatch", p(|w| w.dispatch_ms)),
        ("script", p(|w| w.script_ms)),
        ("style", p(|w| w.style_ms)),
        ("layout", p(|w| w.layout_ms)),
        ("paint", p(|w| w.paint_ms)),
        ("raster", present.raster_ms),
        ("present", present.present_ms),
    ];
    let frame_ms = round3(phases.iter().map(|(_, ms)| ms).sum());
    let mut phase_map = serde_json::Map::new();
    for (name, ms) in phases {
        phase_map.insert(name.to_string(), json!(round3(ms)));
    }
    let c = |f: fn(&PageWork) -> u64| page.map_or(0, f);
    let line = json!({
        "t_ms": round3(t_ms),
        "interval_ms": round3(interval_ms),
        "view": view,
        "role": page.map_or(Value::Null, |w| json!(w.role)),
        "url": page.map_or(Value::Null, |w| json!(w.url)),
        "nav": nav,
        "generation": generation,
        "new": new,
        "input": page.and_then(|w| w.input.as_ref()).map_or(Value::Null, |i| json!({
            "kind": i.kind, "dx": i.dx, "dy": i.dy, "phase": i.phase, "events": i.events,
        })),
        "input_to_present_ms": input_to_present_ms.map_or(Value::Null, |ms| json!(round3(ms))),
        "input_wait_ms": page.and_then(|w| w.input_wait_ms).map_or(Value::Null, |ms| json!(round3(ms))),
        "acquire_wait_ms": round3(present.acquire_wait_ms),
        "phases_ms": phase_map,
        "threads": {
            "page": page.map_or(Value::Null, |w| json!(w.thread)),
            "present": present.thread,
        },
        "counters": {
            "elements_restyled": c(|w| w.elements_restyled),
            "boxes_laid_out": c(|w| w.boxes_laid_out),
            "display_items": c(|w| w.display_items),
            "layout_passes": c(|w| w.layout_passes),
            "style_builds": c(|w| w.style_builds),
            "full_rebuilds": c(|w| w.full_rebuilds),
            "full_rebuild": c(|w| w.full_rebuilds) > 0,
        },
        "raster": {
            "commands": present.commands,
            "culled": present.culled,
            "indexed_skipped": present.indexed_skipped,
            "index_rebuilt": present.index_rebuilt,
            "rebuilds": present.rebuilds,
            "per_pass": present.per_pass,
            "quads": present.quads,
            "draws": present.draws,
            "gradient_bakes": present.gradient_bakes,
            "gradient_bake_ms": round3(present.gradient_bake_ms),
        },
        "frame_ms": frame_ms,
        "over_16ms": frame_ms > LONG_FRAME_MS,
        "over_50ms": frame_ms > VERY_LONG_FRAME_MS,
    });
    line.to_string()
}

/// Lines waiting for the writer thread, at most; past it a line is dropped and counted.
pub const QUEUE_LINES: usize = 4096;

/// How long [`flush_on_exit`] waits for the writer before it lets the app go.
pub const EXIT_FLUSH_WAIT: Duration = Duration::from_millis(200);

/// What the writer thread is sent: a line, or a request to flush and say so.
enum Msg {
    Line(String),
    Flush(SyncSender<()>),
}

/// The open file, on the writer thread.
struct Sink {
    out: std::io::BufWriter<std::fs::File>,
    held: usize,
    written: u64,
    full: bool,
    last_flush: Instant,
}

impl Sink {
    fn write(&mut self, line: &str) {
        if self.full {
            return;
        }
        let bytes = line.len() as u64 + 1;
        if self.written + bytes + 64 > MAX_FILE_BYTES {
            let _ = writeln!(self.out, "{{\"truncated\":true}}");
            self.flush();
            self.full = true;
            return;
        }
        let _ = writeln!(self.out, "{line}");
        self.written += bytes;
        self.held += 1;
        if self.held >= FLUSH_LINES || self.last_flush.elapsed() >= FLUSH_EVERY {
            self.flush();
        }
    }

    fn flush(&mut self) {
        let _ = self.out.flush();
        self.held = 0;
        self.last_flush = Instant::now();
    }
}

/// Lines dropped because the writer thread fell behind (or could not open its file).
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Lines the frame log has dropped so far rather than wait for its writer.
pub fn dropped_lines() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}

/// The writer thread's queue, started with the first line. `None` when the thread could not start.
static QUEUE: OnceLock<Option<SyncSender<Msg>>> = OnceLock::new();

fn queue() -> Option<&'static SyncSender<Msg>> {
    QUEUE.get_or_init(|| start(file_path())).as_ref()
}

/// Start a writer thread for the file at `path`; its queue.
fn start(path: Option<PathBuf>) -> Option<SyncSender<Msg>> {
    let (tx, rx) = sync_channel::<Msg>(QUEUE_LINES);
    std::thread::Builder::new()
        .name("hiwave-frame-log".into())
        .spawn(move || writer(rx, path))
        .map_err(
            |e| tracing::warn!(error = %e, "Frame log: no writer thread; no frames are logged"),
        )
        .ok()
        .map(|_| tx)
}

/// The writer thread: opens the file and writes what comes. Whenever nothing more is queued it
/// flushes, so a process stopped without [`flush_on_exit`] (a signal, a crash) loses at most the
/// lines still in flight; a long burst still flushes every [`FLUSH_LINES`] lines and once
/// [`FLUSH_EVERY`] has passed. Drops are noted as `{"dropped_lines": n}` lines.
fn writer(rx: Receiver<Msg>, path: Option<PathBuf>) {
    // Without a file the thread ends, and every later line counts as dropped.
    let Some(mut sink) = path.and_then(open) else {
        return;
    };
    let mut reported = 0;
    loop {
        let mut next = rx.recv_timeout(FLUSH_EVERY);
        loop {
            let dropped = dropped_lines();
            if dropped != reported {
                reported = dropped;
                sink.write(&json!({ "dropped_lines": dropped }).to_string());
            }
            match next {
                Ok(Msg::Line(line)) => sink.write(&line),
                Ok(Msg::Flush(done)) => {
                    sink.flush();
                    let _ = done.try_send(());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    sink.flush();
                    return;
                }
            }
            next = match rx.try_recv() {
                Ok(msg) => Ok(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
            };
        }
        // Nothing more queued: the file holds every line sent so far.
        sink.flush();
    }
}

/// Ask the writer behind `queue` to flush everything sent before this call, and wait for it at
/// most `limit` in all. Whether it did.
fn flush_and_wait(queue: &SyncSender<Msg>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let (done_tx, done_rx) = sync_channel(1);
    let mut msg = Msg::Flush(done_tx);
    loop {
        match queue.try_send(msg) {
            Ok(()) => break,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(back)) => {
                if Instant::now() >= deadline {
                    return false;
                }
                msg = back;
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    done_rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .is_ok()
}

/// At app exit: have the writer put every line sent so far in the file. Waits at most
/// [`EXIT_FLUSH_WAIT`], so exit never hangs on it; does nothing when the log never started.
pub fn flush_on_exit() {
    let Some(Some(queue)) = QUEUE.get() else {
        return;
    };
    if !flush_and_wait(queue, EXIT_FLUSH_WAIT) {
        tracing::warn!(
            "Frame log: the writer did not flush in time at exit; its last lines may be lost"
        );
    }
}

/// `~/Library/Logs/hiwave` (or `HIWAVE_FRAME_LOG_DIR`) and the file's name: the time now and the pid.
fn file_path() -> Option<PathBuf> {
    let dir = match std::env::var_os("HIWAVE_FRAME_LOG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME")?).join("Library/Logs/hiwave"),
    };
    // The pid too: two launches in the same second (a test driver's seed launch, then the run)
    // write two files.
    Some(dir.join(format!(
        "frames-{}-{}.jsonl",
        local_stamp(),
        std::process::id()
    )))
}

/// Local time as `YYYYMMDDTHHMMSS`, as the hand-test logs are named (seconds since the epoch
/// where there is no `localtime_r`).
#[cfg(not(unix))]
fn local_stamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .to_string()
}

#[cfg(unix)]
fn local_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as libc::time_t;
    // SAFETY: `localtime_r` writes only into `tm`, which outlives the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&now, &mut tm).is_null() };
    if !ok {
        return format!("{now}");
    }
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

fn open(path: PathBuf) -> Option<Sink> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(file) => {
            tracing::info!(path = %path.display(), "Frame log: writing one line per presented frame");
            let mut sink = Sink {
                out: std::io::BufWriter::with_capacity(256 * 1024, file),
                held: 0,
                written: 0,
                full: false,
                last_flush: Instant::now(),
            };
            let header = json!({
                "frame_log": 1,
                "pid": std::process::id(),
                "started_local": local_stamp(),
                "content_thread": crate::content_thread_enabled(),
                "long_frame_ms": LONG_FRAME_MS,
                "very_long_frame_ms": VERY_LONG_FRAME_MS,
            });
            sink.write(&header.to_string());
            Some(sink)
        }
        Err(e) => {
            tracing::warn!(error = %e, "Frame log: could not open its file; no frames are logged");
            None
        }
    }
}

/// Hand one line to the writer thread. Never waits: a full queue drops the line and counts it.
pub(crate) fn write_line(line: &str) {
    #[cfg(test)]
    if test_sink::take(line) {
        return;
    }
    let sent = queue().is_some_and(|q| q.try_send(Msg::Line(line.to_string())).is_ok());
    if !sent {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Write the line for a frame the presenter drew.
#[allow(clippy::too_many_arguments)]
pub(crate) fn log_frame(
    interval_ms: f64,
    view: u64,
    nav: u64,
    generation: u64,
    new: bool,
    page: Option<&PageWork>,
    present: &PresentWork,
    input_to_present_ms: Option<f64>,
) {
    let line = frame_line(
        now_ms(),
        interval_ms,
        view,
        nav,
        generation,
        new,
        page,
        present,
        input_to_present_ms,
    );
    write_line(&line);
}

/// Tests: the log on or off for this thread, its lines kept in memory instead of a file. Only the
/// headless suite's `frame_log_tests` use it, so a plain test build leaves it out.
#[cfg(all(test, feature = "headless"))]
pub(crate) fn capture_for_this_thread(on: bool) -> std::rc::Rc<std::cell::RefCell<Vec<String>>> {
    test_sink::install(on)
}

#[cfg(test)]
mod test_sink {
    use std::cell::RefCell;
    use std::rc::Rc;

    thread_local! {
        static SINK: RefCell<Option<(bool, Rc<RefCell<Vec<String>>>)>> = const { RefCell::new(None) };
    }

    #[cfg(feature = "headless")]
    pub(super) fn install(on: bool) -> Rc<RefCell<Vec<String>>> {
        let lines = Rc::new(RefCell::new(Vec::new()));
        SINK.with(|s| *s.borrow_mut() = Some((on, lines.clone())));
        lines
    }

    pub(super) fn forced() -> Option<bool> {
        SINK.with(|s| s.borrow().as_ref().map(|(on, _)| *on))
    }

    /// Whether a test sink on this thread took the line.
    pub(super) fn take(line: &str) -> bool {
        SINK.with(|s| match s.borrow().as_ref() {
            Some((_, lines)) => {
                lines.borrow_mut().push(line.to_string());
                true
            }
            None => false,
        })
    }
}

/// The writer thread on a real file (SCROLL-LAG, R2 on #1857): the owner's run is "scroll, then quit",
/// so the tail of a session must reach the file.
#[cfg(test)]
mod writer_tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hiwave-frame-log-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("frames.jsonl")
    }

    fn line(n: usize) -> Msg {
        Msg::Line(format!("{{\"n\":{n}}}"))
    }

    fn read(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn a_steady_trickle_of_lines_is_flushed_within_about_a_second() {
        let path = scratch("trickle");
        let queue = start(Some(path.clone())).expect("a writer thread");
        // A line every 300 ms, as a view's refresh and the chrome's frames send them: the queue is
        // never idle for a whole second, and nowhere near 256 lines are sent.
        for n in 0..8 {
            queue.try_send(line(n)).expect("room in the queue");
            std::thread::sleep(Duration::from_millis(300));
        }
        // The first line is now over 2 s old; it was due in the file after about 1 s.
        let text = read(&path);
        drop(queue);
        assert!(
            text.contains("{\"n\":0}"),
            "a 2 s old line is still unflushed: {text:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn lines_are_in_the_file_as_soon_as_the_writer_has_nothing_queued() {
        // A stop with no exit flush (the driver's SIGTERM, a crash) must not lose what was sent:
        // R1 on #1857 lost the last 7 of 8 scroll frames, held for the next timed flush.
        let path = scratch("idle");
        let queue = start(Some(path.clone())).expect("a writer thread");
        for n in 0..3 {
            queue.try_send(line(n)).expect("room in the queue");
        }
        // Well under the one-second flush; a loaded runner still writes three lines in time.
        let deadline = Instant::now() + Duration::from_millis(600);
        let mut text = read(&path);
        while !text.contains("{\"n\":2}") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            text = read(&path);
        }
        drop(queue);
        for n in 0..3 {
            assert!(
                text.contains(&format!("{{\"n\":{n}}}")),
                "line {n} is not in the file yet: {text:?}"
            );
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn lines_sent_just_before_exit_are_in_the_file() {
        let path = scratch("exit");
        let queue = start(Some(path.clone())).expect("a writer thread");
        for n in 0..5 {
            queue.try_send(line(n)).expect("room in the queue");
        }
        // The app's exit waits 200 ms; a loaded test runner gets more room for the same call.
        assert!(
            flush_and_wait(&queue, Duration::from_secs(2)),
            "the writer did not flush when asked"
        );
        // The queue stays open, as the app's never closes: only the flush can have written these.
        let text = read(&path);
        for n in 0..5 {
            assert!(
                text.contains(&format!("{{\"n\":{n}}}")),
                "line {n} is missing: {text:?}"
            );
        }
        drop(queue);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_exit_flush_never_waits_past_its_limit() {
        // A writer that never reads, its queue already full.
        let (queue, _stuck) = sync_channel::<Msg>(1);
        queue.try_send(line(0)).unwrap();
        let began = Instant::now();
        assert!(!flush_and_wait(&queue, Duration::from_millis(100)));
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "waited {:?}",
            began.elapsed()
        );
        // And with room in the queue but no answer.
        let (queue, _stuck) = sync_channel::<Msg>(4);
        let began = Instant::now();
        assert!(!flush_and_wait(&queue, Duration::from_millis(100)));
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "waited {:?}",
            began.elapsed()
        );
        // A writer that is gone answers at once.
        let (queue, gone) = sync_channel::<Msg>(4);
        drop(gone);
        assert!(!flush_and_wait(&queue, Duration::from_secs(5)));
    }
}
