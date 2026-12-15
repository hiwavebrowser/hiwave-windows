//! Where the page's script reaches the Inspector: the console handler, the
//! page errors the JS runtime describes (exceptions, unhandled rejections,
//! modules that threw after a top-level `await`) and the unimplemented
//! members the bindings saw. Every function here returns at once when the
//! view's Inspector has nobody listening, unless `HIWAVE_CONSOLE_LOG=1`
//! (see `console_log`), which mirrors console output and those page errors
//! into the tracing log, or `HIWAVE_CONSOLE_LOG=<path>` (see
//! `console_file`), which writes them, as text, to a file of their own.
//!
//! An error record is built from the runtime's report only, never from the
//! script log's text: the report holds no text the page chose unless error
//! text is asked for (see `rustkit_js::ErrorReport`).

use std::sync::Arc;

use rustkit_bindings::DomBindings;

use crate::inspector::{cap, ConsoleLevel, Inspector, InspectorEvent, MAX_MESSAGE_CHARS};
use crate::{EngineFailure, ScriptOutcome, ScriptRecord};

/// Set up a document's new bindings for a listening Inspector: console
/// calls with their positions, error reports, unsupported members' callers.
/// Nothing is set up (and nothing costs anything) when nobody listens and
/// `HIWAVE_CONSOLE_LOG` is unset. `view` is the engine's id for the view.
pub(crate) fn attach(bindings: &DomBindings, inspector: &Arc<Inspector>, view: u64) {
    // The console file wants what the tracing mirror wants of the runtime:
    // the text of console calls and of errors. `mirror` is either of them.
    inspector.set_view_id(view);
    let file = crate::console_file::enabled();
    let mirror = crate::console_log::enabled() || file;
    let listening = inspector.is_active();
    if !listening && !mirror {
        return;
    }
    // Redaction is the Inspector's. The mirror logs the text the page wrote,
    // so while it is on the line stays text and the Inspector, unless it
    // keeps console text, is handed each call's shape line instead.
    if listening && !mirror {
        bindings.set_console_redaction(!inspector.keeps_console_text());
    }
    let shapes = mirror && !inspector.keeps_console_text();
    let sink = inspector.clone();
    let page = file.then(|| crate::console_file::Page::new(view, &bindings.location().href));
    bindings.set_console_handler(Box::new(move |level, message, at, stack| {
        crate::console_log::console_message(view, level, message, at);
        if let Some(page) = &page {
            let at = at.map(|at| (at.path.as_str(), at.line, method_column(level, at.column)));
            crate::console_file::console(page, level, message, at);
        }
        if !shapes {
            console_record(&sink, level, message, at, stack);
        }
    }));
    if shapes {
        let sink = inspector.clone();
        // Shapes only: a stack's function names are page text too.
        bindings.set_console_shape_handler(Box::new(move |level, shape, at, stack| {
            console_record(&sink, level, shape, at, &nameless(stack))
        }));
    }
    // T6d: while somebody listens, each call reaches the Inspector as it is
    // made, so a panel reads the console of a script still running (the
    // devtools thread answers it; the page is never asked). Otherwise the
    // calls wait for the flush at the script's end, as before. The console
    // file is always handed them as they are made: a script that hangs, or
    // that the budget stops, has no end to wait for, and its lines are the
    // ones wanted. The runtime's cap on hand-overs a second bounds it.
    let live = inspector.clone();
    bindings.set_console_live(Some(Box::new(move || file || live.is_active())));
    // Past the live cap calls are held for the flush; a script that hangs
    // after a hot loop never flushes, so the count is readable meanwhile.
    bindings.set_console_held_counter(Some(inspector.console_held_counter()));
    let keep_text = if mirror { true } else { inspector.keeps_error_text() };
    let _ = bindings.set_error_details(true, keep_text);
    // The tracing mirror quotes the source around a throw. The Inspector
    // and the console file do not, so the text is kept only while it is on.
    bindings.capture_script_sources(crate::console_log::enabled());
}

/// Boa places a console call at its `(`; a browser places it at the
/// method's name (`console.log(` is `log`), which is the name's length
/// before.
fn method_column(level: rustkit_js::LogLevel, column: u32) -> u32 {
    let method_len = match level {
        rustkit_js::LogLevel::Log => 3,
        rustkit_js::LogLevel::Info | rustkit_js::LogLevel::Warn => 4,
        rustkit_js::LogLevel::Error | rustkit_js::LogLevel::Debug => 5,
    };
    if column > method_len { column - method_len } else { column }
}

/// `stacks` with every function name dropped: frames keep their place.
fn nameless(stacks: &rustkit_js::ConsoleStacks) -> rustkit_js::ConsoleStacks {
    let strip = |frames: &[rustkit_js::ScriptFrame]| {
        frames.iter().map(|f| rustkit_js::ScriptFrame { function: None, at: f.at.clone() }).collect()
    };
    rustkit_js::ConsoleStacks { caller: strip(&stacks.caller), error: strip(&stacks.error) }
}

/// One console call, as its line (text or shape) reached the handler, onto
/// the Inspector, if anybody listens, with a `console.error`'s stacks.
fn console_record(
    sink: &Inspector,
    level: rustkit_js::LogLevel,
    message: &str,
    at: Option<&rustkit_js::ScriptPosition>,
    stacks: &rustkit_js::ConsoleStacks,
) {
    if !sink.is_active() {
        return;
    }
    let location = at.and_then(|at| sink.frame_location(&at.path, at.line, method_column(level, at.column)));
    let level = match level {
        rustkit_js::LogLevel::Log => ConsoleLevel::Log,
        rustkit_js::LogLevel::Info => ConsoleLevel::Info,
        rustkit_js::LogLevel::Warn => ConsoleLevel::Warn,
        rustkit_js::LogLevel::Error => ConsoleLevel::Error,
        rustkit_js::LogLevel::Debug => ConsoleLevel::Debug,
    };
    sink.console_with_stacks(level, message, location, stacks);
}

/// Push `record` onto a script log. A page exception in it reaches the
/// Inspector from the runtime's report at the next drain; only the engine's
/// own failures (a panic inside the JS engine, an import map it refused),
/// which the engine marks where it raises them, are recorded from here,
/// with a fixed message. What page script threw is never one of them,
/// whatever its text.
///
/// A script the loop-iteration limit ended gets a log line of its own, as a
/// watchdog stop does (`Script stopped at the live stop`): in the app a
/// bare `while (true) {}` reaches the limit long before the budget, and
/// until H19 nothing in the log said why it ended.
pub(crate) fn log_script(log: &mut Vec<ScriptRecord>, inspector: &Inspector, record: ScriptRecord) {
    match &record.outcome {
        ScriptOutcome::EngineFailed(failure) => engine_error(inspector, failure, &record.source),
        ScriptOutcome::Threw(message) if is_loop_limit(message) => {
            tracing::warn!(
                source = %record.source,
                elapsed_ms = record.elapsed_ms,
                "Script stopped at the loop-iteration limit"
            );
            // A forced end: inside a load it is the load's one stop (#1612 R1).
            crate::note_load_forced_end();
        }
        ScriptOutcome::Threw(message) if is_recursion_limit(message) || is_job_cap(message) => crate::note_load_forced_end(),
        _ => {}
    }
    log.push(record);
}

/// The error Boa raises at the loop-iteration limit, as the script log
/// holds it.
fn is_loop_limit(message: &str) -> bool {
    message.contains("RuntimeLimitError: reached the maximum number of iteration loops")
}

/// The error Boa raises at the host re-entry (recursion) limit, which the
/// page cannot catch, as the script log holds it.
fn is_recursion_limit(message: &str) -> bool {
    message.contains("RuntimeLimitError: reached the maximum number of recursive calls")
}

/// The error the microtask job cap raises when it ends a drain (`rustkit-js` executor): a forced end
/// as the limits above are, since the page did not stop the drain, the engine did (#2410 nit 2).
fn is_job_cap(message: &str) -> bool {
    message.contains("Job queue iteration limit (") || message.contains("Job queue total job limit (")
}

/// The engine's own `failure` as a `script_error` with a fixed message.
pub(crate) fn engine_error(inspector: &Inspector, failure: &EngineFailure, script: &str) {
    let (message, length) = match failure {
        EngineFailure::Panic => ("JS engine panic", None),
        EngineFailure::ImportMap(why) => ("import map rejected", Some(why.chars().count() as u64)),
    };
    inspector.emit_with(|inspector| InspectorEvent::ScriptError {
        name: String::new(),
        message: Some(message.to_string()),
        location: None,
        stack: None,
        unhandled_rejection: false,
        script: inspector.url_text(script),
        value: "engine".to_string(),
        message_len: length,
        inserted_by: None,
    });
}

/// One page error, from the runtime's report: under `script` unless it is a
/// module's own late error.
pub(crate) fn script_error(inspector: &Inspector, report: &rustkit_js::ErrorReport, script: &str) {
    inspector.emit_with(|inspector| {
        let location = report
            .frames
            .iter()
            .find_map(|f| inspector.frame_location(&f.path, f.line, f.column))
            .filter(|_| report.located);
        let named: Vec<_> = report
            .frames
            .iter()
            .enumerate()
            .map(|(i, at)| (report.functions.get(i).and_then(|f| f.as_deref()), at))
            .collect();
        let stack = inspector.stack_text(&named);
        InspectorEvent::ScriptError {
            name: report.name.unwrap_or("").to_string(),
            // The runtime keeps the text while the mirror is on (`attach`);
            // the Inspector keeps it only under its own rule (#791 R1).
            message: report
                .message
                .as_deref()
                .filter(|_| inspector.keeps_error_text())
                .map(|m| cap(m, MAX_MESSAGE_CHARS).0),
            location,
            stack,
            unhandled_rejection: report.rejection,
            script: inspector.url_text(report.module.as_deref().unwrap_or(script)),
            value: report.value.to_string(),
            message_len: report.message_len.map(|n| n as u64),
            // Like `location`: an `eval` or `on*` throw does not borrow
            // its outer script's inserter.
            inserted_by: report
                .frames
                .first()
                .filter(|_| report.located)
                .and_then(|f| inspector.inserted_by(&f.path)),
        }
    });
}

/// After `source` ran: the errors its listeners and timers reported go onto
/// the log (as before), then, for a listening Inspector only, the page's
/// error reports and unimplemented members. `elapsed_ms` is the wall time of the step that ran
/// (its listeners or timer callbacks), as a script's own record carries its time (H19c). The
/// report does not say which callback threw, and the step is one stretch of time however many
/// errors it reported: the first of its records carries the step's time and the others 0, so a
/// total over the log (a capture's script time) counts the step once (SCRIPT-TIME-DUP). 0 for
/// all where the caller has no step timer.
pub(crate) fn drain_reports(
    bindings: &DomBindings,
    inspector: &Inspector,
    log: &mut Vec<ScriptRecord>,
    source: &str,
    elapsed_ms: u64,
) {
    for (nth, message) in bindings.take_reported_errors().into_iter().enumerate() {
        log.push(ScriptRecord {
            source: source.to_string(),
            bytes: 0,
            elapsed_ms: if nth == 0 { elapsed_ms } else { 0 },
            outcome: ScriptOutcome::Threw(message),
        });
    }
    drain_quiet(bindings, inspector, source);
}

/// After the page's script `script` ran: what its listeners and callbacks
/// reported (a synchronous `click()`, a custom element reaction) goes to the
/// Inspector now, as this script's, and onto `carried` for the script log,
/// which records it under the lifecycle step that drains next, as it always
/// has: a script whose listener threw is not a script that threw.
pub(crate) fn drain_script_reports(bindings: &DomBindings, inspector: &Inspector, carried: &mut Vec<String>, script: &str) {
    carried.extend(bindings.take_reported_errors());
    drain_quiet(bindings, inspector, script);
}

/// The page's error reports and unimplemented members since the last
/// drain: Inspector events only, never script log records (the board's
/// counts stay what they were).
fn drain_dynamic_imports(bindings: &DomBindings, mirror: bool) {
    let failures = bindings.take_dynamic_import_failures();
    if !mirror {
        return;
    }
    for failure in failures {
        crate::console_log::dynamic_import_failed(&failure.specifier, &failure.url, &failure.reason);
    }
}

pub(crate) fn drain_quiet(bindings: &DomBindings, inspector: &Inspector, source: &str) {
    let mirror = crate::console_log::enabled() || crate::console_file::enabled();
    if !inspector.is_active() && !mirror {
        drain_dynamic_imports(bindings, false);
        return;
    }
    drain_errors(bindings, inspector, source);
    if !inspector.is_active() {
        return;
    }
    for (interface, member, count, at) in bindings.take_unsupported_apis() {
        let location = at.and_then(|at| inspector.frame_location(&at.path, at.line, at.column));
        inspector.unsupported_api(&interface, &member, count, location);
    }
}

/// The page's error reports since the last drain, under `source`.
pub(crate) fn drain_errors(bindings: &DomBindings, inspector: &Inspector, source: &str) {
    let mirror = crate::console_log::enabled();
    let file = crate::console_file::enabled();
    let listening = inspector.is_active();
    drain_dynamic_imports(bindings, mirror);
    if !listening && !mirror && !file {
        return;
    }
    let page = file.then(|| crate::console_file::Page::new(inspector.view_id(), &bindings.location().href));
    for report in bindings.take_error_reports() {
        // An error the page cancelled is in no console (Chrome prints none):
        // not in the console file, not in the Inspector. The engine's own
        // log has it, marked.
        let shown = !report.canceled;
        if let Some(page) = page.as_ref().filter(|_| shown) {
            crate::console_file::page_error(page, &report);
        }
        if mirror {
            let window = report.frames.first().and_then(|frame| {
                bindings.script_source(&frame.path).and_then(|text| crate::console_log::excerpt(&text, frame.line, frame.column))
            });
            crate::console_log::page_error(inspector.view_id(), &report, source, window);
        }
        if listening && shown {
            script_error(inspector, &report, source);
        }
    }
}
