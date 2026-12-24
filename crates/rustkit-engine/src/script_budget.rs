use super::*;

/// JavaScript execution charged against the script budget of one load, or
/// of one live turn. Network waits are not charged, and they are not run
/// with a turn armed: the watchdog is armed once per execution (a script,
/// a callback, a microtask drain) and disarmed before the next await.
pub(crate) struct ScriptJs {
    pub(crate) limit_us: std::cell::Cell<u64>,
    /// Where one execution is stopped, from its own start, when it is not
    /// the allowance left (`EngineConfig::live_script_stop_ms`); 0: the
    /// allowance left, as a load's budget is.
    pub(crate) stop_us: std::cell::Cell<u64>,
    pub(crate) spent_us: std::cell::Cell<u64>,
    pub(crate) interrupt: std::cell::Cell<bool>,
    /// Non-zero while an execution is on the stack. A nested one joins it.
    pub(crate) depth: std::cell::Cell<u32>,
    pub(crate) stopped: std::cell::Cell<bool>,
    /// How long the execution that was stopped had run.
    pub(crate) stopped_us: std::cell::Cell<u64>,
    /// How far that execution ran past its allowance.
    pub(crate) overrun: std::cell::RefCell<Option<std::time::Duration>>,
    /// Monotonic start of the open execution; 0 when none is open.
    pub(crate) exec_started_us: std::cell::Cell<u64>,
    /// CAPTURE-SCRIPT-BUDGET: nanoseconds one unit of JavaScript work is charged as; 0 charges
    /// wall-clock time (`EngineConfig::script_budget_unit_ns`).
    pub(crate) unit_ns: std::cell::Cell<u64>,
    /// With `unit_ns`: real time the executions have taken, and the backstop it may reach.
    pub(crate) wall_spent_us: std::cell::Cell<u64>,
    pub(crate) wall_limit_us: std::cell::Cell<u64>,
    /// With `unit_ns`: units charged per element a forced layout lays out
    /// (`EngineConfig::script_budget_layout_units_per_element`).
    pub(crate) layout_units: std::cell::Cell<u64>,
    /// The view whose load this install is (`install_load_script_js`); 0 for
    /// a live turn's. Keys `LOAD_STOPPED`.
    pub(crate) load_view: std::cell::Cell<u64>,
    /// What the open execution is stopped at, for its log line
    /// (`log_script_stopped`): "script budget", "live stop" or "stop grace".
    pub(crate) stop_kind: std::cell::Cell<&'static str>,
}

thread_local! {
    pub(crate) static SCRIPT_JS: ScriptJs = const { ScriptJs {
        limit_us: std::cell::Cell::new(0),
        stop_us: std::cell::Cell::new(0),
        spent_us: std::cell::Cell::new(0),
        interrupt: std::cell::Cell::new(false),
        depth: std::cell::Cell::new(0),
        stopped: std::cell::Cell::new(false),
        stopped_us: std::cell::Cell::new(0),
        overrun: std::cell::RefCell::new(None),
        exec_started_us: std::cell::Cell::new(0),
        unit_ns: std::cell::Cell::new(0),
        wall_spent_us: std::cell::Cell::new(0),
        wall_limit_us: std::cell::Cell::new(0),
        layout_units: std::cell::Cell::new(0),
        load_view: std::cell::Cell::new(0),
        stop_kind: std::cell::Cell::new("script budget"),
    }};
    /// The views on this thread whose current load has had an execution
    /// ended by force: the watchdog's stop, the host deadline, or the loop
    /// or recursion limit. Kept across the load's installs (the page-script
    /// phase, then a yielding load's tail) and cleared when the view's next
    /// load starts or the view goes: the live stop is paid once per load, and
    /// every later execution of it gets `STOP_GRACE`. By view, not by thread:
    /// engines can share the window thread, and one engine holds several
    /// views (#1612 R1).
    pub(crate) static LOAD_STOPPED: std::cell::RefCell<std::collections::HashSet<u64>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
    /// Elements laid out by layouts script forced on this thread so far (wrapping; take the
    /// difference of two readings): what `ScriptJs::layout_units` charges.
    pub(crate) static FORCED_LAYOUT_ELEMENTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The default of `EngineConfig::script_budget_layout_units_per_element`: 160, 80 us an element
/// at parity-capture's 0.5 us a unit. Chosen on squarespace's offline replay with a pinned clock
/// (Windows, 2026-11-29): at 160 its load stops where the wall-clock budget stopped it (256 timer
/// callbacks and 9 relayouts, as `develop`); at 0, 10 and 40 it runs on (406, 392, 358 callbacks).
pub const SCRIPT_LAYOUT_UNITS_PER_ELEMENT: u64 = 160;

/// Elements laid out by layouts script forced on the calling thread so far (wrapping; take the
/// difference of two readings), charged with the units of JavaScript (CAPTURE-SCRIPT-BUDGET).
pub fn forced_layout_elements() -> u64 {
    FORCED_LAYOUT_ELEMENTS.with(std::cell::Cell::get)
}

/// Charges JavaScript against `limit` until dropped. One load or one live
/// turn installs one; executions inside it share what is left. `stop`, when
/// given, is where each execution is stopped instead of at what is left of
/// `limit` (a live turn with `EngineConfig::live_script_stop_ms`): `limit`
/// then only decides whether another execution starts.
pub(crate) struct ScriptJsInstall;

pub(crate) fn install_script_js(limit: std::time::Duration, stop: Option<std::time::Duration>, interrupt: bool) -> ScriptJsInstall {
    SCRIPT_JS.with(|js| {
        js.limit_us
            .set(limit.as_micros().min(u64::MAX as u128) as u64);
        js.stop_us
            .set(stop.map_or(0, |stop| stop.as_micros().clamp(1, u64::MAX as u128) as u64));
        js.spent_us.set(0);
        js.interrupt.set(interrupt);
        js.depth.set(0);
        js.stopped.set(false);
        js.stopped_us.set(0);
        *js.overrun.borrow_mut() = None;
        js.unit_ns.set(0);
        js.wall_spent_us.set(0);
        js.wall_limit_us.set(0);
        js.layout_units.set(0);
        js.load_view.set(0);
    });
    script_net::clear_parked_deliveries();
    ScriptJsInstall
}

/// [`install_script_js`] for one of `view`'s load phases: the load budget,
/// each execution stopped at [`load_stop`]. `fresh` when the load starts here
/// (its page scripts), not when it goes on (a yielding load's tail): a fresh
/// load forgets that the view's previous one had an execution stopped.
pub(crate) fn install_load_script_js(
    config: &EngineConfig,
    budget: std::time::Duration,
    view: EngineViewId,
    fresh: bool,
) -> ScriptJsInstall {
    let install = install_script_js(budget, load_stop(config), config.interrupt_scripts_at_budget);
    SCRIPT_JS.with(|js| js.load_view.set(view.0));
    if fresh {
        forget_load_stop(view);
    }
    install
}

/// A lifecycle step of a yielded load tail (`event:load`, `timers`) ended in the error `message`: its
/// script-log record.
pub(crate) fn log_step_threw(log: &mut Vec<ScriptRecord>, inspector: &Inspector, source: &str, elapsed_ms: u64, message: String) {
    // Through `log_script`, as the blocking load's steps go: a limit or the job cap that ended the step
    // is the load's one stop.
    inspector_glue::log_script(
        log,
        inspector,
        ScriptRecord { source: source.into(), bytes: 0, elapsed_ms, outcome: ScriptOutcome::Threw(message) },
    );
}

/// `view`'s load has had no forced end (a fresh load, or the view is gone).
pub(crate) fn forget_load_stop(view: EngineViewId) {
    LOAD_STOPPED.with(|stopped| stopped.borrow_mut().remove(&view.0));
}

/// An execution of the open load install was ended by force: its view's load
/// has paid its one stop. Called for the watchdog's stop and, from
/// `inspector_glue::log_script`, for the loop or recursion limit and the
/// microtask job cap. No-op outside a load.
pub(crate) fn note_load_forced_end() {
    let view = SCRIPT_JS.with(|js| js.load_view.get());
    if view != 0 {
        LOAD_STOPPED.with(|stopped| stopped.borrow_mut().insert(view));
    }
}

/// Units of JavaScript work run on the calling thread so far (wrapping; take the difference of two
/// readings): the unit `EngineConfig::script_budget_unit_ns` charges (CAPTURE-SCRIPT-BUDGET).
pub fn js_work_units() -> u64 {
    rustkit_js::work_units()
}

/// P4 work counters: bytecode ops run on the calling thread so far (wrapping; take the difference
/// of two readings), with `RUSTKIT_WORK_COUNTERS=1` in the environment; `None` with it off.
pub fn js_bytecode_ops() -> Option<u64> {
    rustkit_js::bytecode_ops()
}

/// CAPTURE-SCRIPT-BUDGET: the load budget just installed is charged in units of JavaScript work, as
/// `config` asks (`EngineConfig::script_budget_unit_ns`); without it it stays wall-clock time. With
/// the watchdog on as well, the watchdog stops an execution at its real-time stop, and the units
/// decide whether the next one starts (REPLAY-INTERRUPT-DEFAULT).
pub(crate) fn charge_load_script_js_in_work(config: &EngineConfig) {
    let Some(unit_ns) = config.script_budget_unit_ns.filter(|ns| *ns > 0) else { return };
    SCRIPT_JS.with(|js| {
        js.unit_ns.set(unit_ns);
        js.wall_limit_us.set(config.script_budget_wall_backstop_ms.saturating_mul(1000).max(1));
        js.layout_units.set(config.script_budget_layout_units_per_element);
    });
}

impl Drop for ScriptJsInstall {
    fn drop(&mut self) {
        SCRIPT_JS.with(|js| {
            js.limit_us.set(0);
            js.stop_us.set(0);
            js.unit_ns.set(0);
            js.layout_units.set(0);
            js.load_view.set(0);
        });
    }
}

/// The installed budget is used up, so another execution must not start.
pub(crate) fn script_js_exhausted() -> bool {
    SCRIPT_JS.with(script_js_exhausted_in)
}

pub(crate) fn script_js_exhausted_in(js: &ScriptJs) -> bool {
    let limit = js.limit_us.get();
    limit > 0
        && (js.spent_us.get() >= limit
            || (js.unit_ns.get() > 0 && js.wall_spent_us.get() >= js.wall_limit_us.get()))
}

/// Whether an execution since install was stopped by the budget.
pub(crate) fn script_js_stopped() -> bool {
    SCRIPT_JS.with(|js| js.stopped.get())
}

/// How long the stopped execution had run, and how far past its allowance.
pub(crate) fn take_script_js_overrun() -> Option<std::time::Duration> {
    SCRIPT_JS.with(|js| js.overrun.borrow_mut().take())
}

/// Milliseconds the stopped execution had run.
pub(crate) fn script_js_stopped_ms() -> u64 {
    SCRIPT_JS.with(|js| js.stopped_us.get() / 1000)
}

/// Run `body` as one script execution. With no budget installed, `body`
/// just runs. The watchdog, when interruption is on, is armed for this
/// call and disarmed before it returns, including when `body` panics.
pub(crate) fn with_script_js<R>(bindings: &DomBindings, body: impl FnOnce() -> R) -> (R, bool) {
    let _turn = wgate::script_turn();
    let (active, nested) = SCRIPT_JS.with(|js| (js.limit_us.get() > 0, js.depth.get() > 0));
    if !active || nested {
        return (body(), false);
    }
    let interrupt = SCRIPT_JS.with(|js| js.interrupt.get());
    let allowance = SCRIPT_JS.with(|js| {
        std::time::Duration::from_micros(js.limit_us.get().saturating_sub(js.spent_us.get()))
    });
    SCRIPT_JS.with(|js| {
        js.depth.set(1);
        js.exec_started_us.set(rustkit_js::mono_us());
    });
    let started = std::time::Instant::now();
    // SYNC-XHR: a synchronous request's network wait inside this execution is not script time.
    let outside_before = rustkit_js::outside_script_us();
    let units_before = rustkit_js::work_units();
    let elements_before = forced_layout_elements();
    // A spent budget stops JavaScript; it never takes the watchdog away.
    // A lifecycle step (`DOMContentLoaded`, `load`, the load's timers) and
    // a module supplied late still run once the budget is gone, and a
    // listener that spins in one of them used to run with no deadline and
    // no turn, holding the window's thread for good (a CNN load; #720 R1).
    // It gets the stop grace: a deadline of now would have resumed a
    // pending async function under an immediate stop, which Boa reports as
    // "async function was interrupted". Deliveries that would land in a
    // turn this short are parked instead (`script_js_resume_would_be_stopped`).
    let (allowance, kind) = if allowance.is_zero() {
        (rustkit_js::control::STOP_GRACE, "stop grace")
    } else {
        (allowance, "script budget")
    };
    // With a stop of its own (a live turn, owner 2026-11-21) the execution
    // runs to that, whatever is left of the allowance: the allowance only
    // decides whether the next one starts (`script_js_exhausted`).
    // A load pays the live stop once (#1612 R1): after one of its
    // executions was stopped, the rest (its later lifecycle steps) get the
    // grace, or a page with N spinning listeners would hold its load N stops.
    let load_stopped = SCRIPT_JS.with(|js| js.load_view.get());
    let load_stopped = load_stopped != 0 && LOAD_STOPPED.with(|stopped| stopped.borrow().contains(&load_stopped));
    let (allowance, kind) = match (SCRIPT_JS.with(|js| js.stop_us.get()), load_stopped) {
        (0, _) => (allowance, kind),
        (_, true) => (rustkit_js::control::STOP_GRACE, "stop grace"),
        (stop, false) => (std::time::Duration::from_micros(stop), "live stop"),
    };
    SCRIPT_JS.with(|js| js.stop_kind.set(kind));
    if interrupt {
        bindings.set_execution_deadline(Some(std::time::Instant::now() + allowance));
        begin_script_turn(bindings, allowance);
    }
    let mut armed = ArmedExecution {
        bindings,
        interrupt,
        open: true,
    };
    let result = body();
    let stopped = armed.finish();
    let elapsed_us = (started.elapsed().as_micros() as u64)
        .saturating_sub(rustkit_js::outside_script_us().wrapping_sub(outside_before));
    if stopped {
        wgate::script_stopped();
        note_load_forced_end();
    }
    SCRIPT_JS.with(|js| {
        if stopped {
            js.stopped.set(true);
            js.spent_us.set(js.limit_us.get());
            js.stopped_us.set(elapsed_us);
        } else {
            // Read before this execution is charged (its real time included).
            let was_spent = script_js_exhausted_in(js);
            // In units of work when the load asks for it (CAPTURE-SCRIPT-BUDGET), with the real
            // time kept for the backstop; otherwise in real time.
            let unit_ns = js.unit_ns.get();
            let charged = if unit_ns > 0 {
                // The layouts the execution forced count with its JavaScript, by the elements
                // they laid out.
                let laid = forced_layout_elements().wrapping_sub(elements_before);
                let units = rustkit_js::work_units()
                    .wrapping_sub(units_before)
                    .saturating_add(laid.saturating_mul(js.layout_units.get()));
                js.wall_spent_us.set(js.wall_spent_us.get().saturating_add(elapsed_us));
                let charge = units.saturating_mul(unit_ns) / 1000;
                // FLIGHT-RECORDER: what this execution was charged, and the budget after it.
                let after = js.spent_us.get().saturating_add(charge).min(js.limit_us.get());
                rustkit_flight::fr_event!(WorkCharged, units, after);
                charge
            } else {
                elapsed_us
            };
            let spent = js.spent_us.get().saturating_add(charged);
            js.spent_us.set(spent.min(js.limit_us.get()));
            // FLIGHT-RECORDER: a budget counted in units of work stops no script mid-run; the
            // execution that spends it is where the load's scripts stop (the next are skipped).
            if js.unit_ns.get() > 0 && !was_spent && script_js_exhausted_in(js) {
                let limit = if js.spent_us.get() >= js.limit_us.get() {
                    "work units"
                } else {
                    "wall backstop"
                };
                let units = rustkit_js::work_units();
                rustkit_flight::fr_event!(BudgetStop, units, js.spent_us.get(), limit);
            }
        }
    });
    (result, stopped)
}

/// Closes the turn [`with_script_js`] opened, on the normal path and on a
/// panic (a panic must not leave the watchdog believing the turn is still
/// running).
pub(crate) struct ArmedExecution<'a> {
    pub(crate) bindings: &'a DomBindings,
    pub(crate) interrupt: bool,
    pub(crate) open: bool,
}

impl ArmedExecution<'_> {
    /// Ends the turn. Whether this execution was stopped.
    pub(crate) fn finish(&mut self) -> bool {
        self.open = false;
        if !self.interrupt {
            SCRIPT_JS.with(|js| {
                js.depth.set(0);
                js.exec_started_us.set(0);
            });
            return false;
        }
        let hit = self.bindings.take_deadline_hit();
        // Read before the deadline is lifted: clearing it forgets the overrun.
        let late = self.bindings.take_deadline_overrun();
        self.bindings.set_execution_deadline(None);
        end_script_turn(self.bindings);
        SCRIPT_JS.with(|js| {
            js.depth.set(0);
            js.exec_started_us.set(0);
            if hit {
                *js.overrun.borrow_mut() = late;
            }
        });
        hit
    }
}

impl Drop for ArmedExecution<'_> {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        if self.interrupt {
            self.bindings.set_execution_deadline(None);
            end_script_turn(self.bindings);
        }
        SCRIPT_JS.with(|js| {
            js.depth.set(0);
            js.exec_started_us.set(0);
        });
    }
}

/// `exec_us` is JavaScript time charged to the open load, including the
/// execution in progress. `budget_us` is that load's allowance. Both are
/// zero when no budget is installed.
pub(crate) fn script_budget_attribution() -> String {
    SCRIPT_JS.with(|js| {
        let spent = js.spent_us.get();
        let started = js.exec_started_us.get();
        let current = if started == 0 {
            0
        } else {
            rustkit_js::mono_us().saturating_sub(started)
        };
        format!(
            "exec_us={} budget_us={}",
            spent.saturating_add(current),
            js.limit_us.get()
        )
    })
}

/// The budget is installed and too little of it is left to resume an async
/// function. A turn that short is stopped by the watchdog before the
/// function's body runs, which rejects it with "async function was
/// interrupted". The answer waits for a later turn.
///
/// With a stop installed (a live turn, or a load with `live_script_stop_ms`)
/// the delivery would run to that stop, so the park is more careful than it
/// needs to be there. It is kept: a parked delivery only waits for the next
/// turn, and dropping the park would change live turns as well (#1612 R1).
pub(crate) fn script_js_resume_would_be_stopped() -> bool {
    SCRIPT_JS.with(|js| {
        let limit = js.limit_us.get();
        if limit == 0 || !js.interrupt.get() {
            return false;
        }
        let remaining = limit.saturating_sub(js.spent_us.get());
        remaining < rustkit_js::control::STOP_GRACE.as_micros() as u64
    })
}

#[cfg(test)]
pub(crate) fn test_leave_script_budget(remaining: std::time::Duration) {
    SCRIPT_JS.with(|js| {
        let limit = js.limit_us.get();
        let remain = remaining.as_micros().min(u128::from(limit)) as u64;
        js.spent_us.set(limit.saturating_sub(remain));
        js.stopped.set(false);
    });
}

/// Classify a `<script>` element. `None` for data blocks
/// (`application/ld+json`, `text/template`, ...), which are not scripts.
pub(crate) fn script_timing(node: &Node) -> Option<Result<ScriptTiming, ScriptOutcome>> {
    let script_type = node
        .get_attribute("type")
        .map(|t| t.trim().to_ascii_lowercase())
        .unwrap_or_default();
    // A trailing parameter (`text/javascript; charset=utf-8`) doesn't
    // change the essence.
    let essence = script_type.split(';').next().unwrap_or("").trim();
    match essence {
        "" | "text/javascript" | "application/javascript" | "application/x-javascript"
        | "text/ecmascript" | "application/ecmascript" | "text/jscript" => {}
        "module" => {}
        _ => return None,
    }
    let module = essence == "module";
    // `nomodule` scripts are skipped, as Chrome skips them. They are the
    // legacy half of a module/nomodule pair: in practice polyfill bundles
    // (Next.js ships ~110 KB of them) that a modern engine does not need,
    // and one of them never returns under Boa (yahoo, weather.com). The
    // attribute is meaningless on a module script.
    if !module && node.get_attribute("nomodule").is_some() {
        return Some(Err(ScriptOutcome::Nomodule));
    }
    let external = node.get_attribute("src").is_some();
    Some(Ok(if external && node.get_attribute("async").is_some() {
        ScriptTiming::Async
    } else if external && node.get_attribute("defer").is_some() {
        ScriptTiming::Defer
    } else if module {
        // A module script, inline or external, runs after the document is
        // parsed, in document order with the `defer` scripts.
        ScriptTiming::Defer
    } else {
        ScriptTiming::Classic
    }))
}

/// Whether a `<script>` element is `type=module`.
pub(crate) fn is_module_script(node: &Node) -> bool {
    node.get_attribute("type")
        .map(|t| t.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("module"))
        .unwrap_or(false)
}

impl EngineConfig {
    /// Create a configuration for parity testing (animations disabled).
    pub fn for_parity_testing() -> Self {
        Self {
            disable_animations: true,
            deterministic_page_clock: true,
            grid_frame_stamps: true,
            ..Default::default()
        }
    }
}

/// `RUSTKIT_CASCADE_TIMING=1` logs a "Cascade timing" line per layout build
/// (the cascade-speed trench's instrument). Read once; off by default.
pub(crate) fn cascade_timing_enabled() -> bool {
    env_once!(bool, std::env::var_os("RUSTKIT_CASCADE_TIMING").is_some_and(|v| v != "0"))
}

/// css-text §4.1 "document white space": the characters that collapse under
/// `white-space: normal`. NOT `char::is_whitespace` — that also says yes to
/// U+00A0 NO-BREAK SPACE, a rendered, non-collapsible character.
pub(crate) fn is_document_white_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}
