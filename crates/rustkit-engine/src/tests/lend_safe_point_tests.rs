//! PANIC-LEND-AT-SAFE-POINT: a load whose script panicked lends its bindings no more to the commands served at
//! its safe points. The panic may have left the context mid-call (a call frame pushed, the realm and recursion
//! depth unrestored), so a click or an eval the window sent meanwhile must run no script in it. Before this the
//! view was retired only where the load ended, and a safe point in between served them in the panicked context.

use super::*;

const PAGE: &str = "<html><body style='margin:0'><button id=b style='position:absolute;left:0;top:0;width:100px;height:40px' \
    onclick='window.__n = (window.__n || 0) + 1'>go</button></body></html>";

/// What a safe point served: the answer to an eval, whether the view was retired after it, and what the click's
/// listener did (read from the bindings the load gets back).
struct Lent {
    eval: Result<String, String>,
    clicks: String,
    retired: bool,
    /// The load's poisoned cell after the safe point.
    poisoned_after: bool,
}

/// One safe point of a load, `poisoned` or not, serving an eval and a click as the window's commands would.
/// With `served_panics` a served command panics (its catch site retires the view, as a timer's turn does).
fn lend(poisoned: bool, served_panics: bool) -> Lent {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    engine.load_html(id, PAGE).expect("load_html");
    engine.render_view(id).expect("render");
    let watch = engine.begin_nav(id).expect("navigation");
    let mut slot = engine.views.get_mut(&id).expect("view").bindings.take();
    let mut log = Vec::new();
    let cell = std::cell::Cell::new(poisoned);
    let mut eval = None;
    {
        let mut serve = |e: &mut Engine| -> Served {
            eval = Some(e.execute_script(id, "String(1 + 1)").map_err(|err| err.to_string()));
            e.click_at_point(id, 10.0, 10.0);
            if served_panics {
                e.retire_script(id);
            }
            Served { ran: true, leave: false }
        };
        let mut serve: Option<&mut ServeFn<'_>> = Some(&mut serve);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        rt.block_on(engine.lend_at_safe_point(id, Some(&watch), &mut serve, &mut slot, &mut log, &cell));
    }
    let clicks = match slot.as_ref().expect("the load gets its bindings back").evaluate("String(window.__n)") {
        Ok(v) => format!("{v:?}"),
        Err(e) => format!("error: {e}"),
    };
    Lent { eval: eval.expect("the safe point served"), clicks, retired: engine.script_retired(id), poisoned_after: cell.get() }
}

/// Without a panic the safe point serves the eval and the click as ever, so the test below is about the panic.
#[test]
fn a_safe_point_of_a_healthy_load_serves_an_eval_and_a_click() {
    let lent = lend(false, false);
    assert!(lent.eval.as_ref().is_ok_and(|v| v.contains('2')), "the eval ran: {:?}", lent.eval);
    assert!(lent.clicks.contains('1'), "the click's listener ran: {}", lent.clicks);
    assert!(!lent.retired);
}

/// A poisoned load: the eval is refused, the click reaches no listener, and the view is retired at that safe
/// point, not at the end of the load.
#[test]
fn a_safe_point_of_a_poisoned_load_serves_no_script() {
    let lent = lend(true, false);
    assert!(lent.eval.is_err(), "the eval was refused: {:?}", lent.eval);
    assert!(!lent.clicks.contains('1'), "no listener ran in the panicked context: {}", lent.clicks);
    assert!(lent.retired, "the view is retired by the safe point");
}

/// The reverse case: the load was healthy, and a command served at the safe point panicked (a timer's turn). Its
/// catch site retires the view, so the load's own cell must follow, or the next parser script runs in the panicked
/// context.
#[test]
fn a_command_served_at_a_safe_point_that_panics_poisons_the_load() {
    let lent = lend(false, true);
    assert!(lent.retired, "the served command's catch site retired the view");
    assert!(lent.poisoned_after, "the load's cell follows, so its next script does not run");
}

/// Control: a served command that does not panic leaves the load's cell alone.
#[test]
fn a_command_served_at_a_safe_point_that_does_not_panic_leaves_the_load_healthy() {
    let lent = lend(false, false);
    assert!(!lent.poisoned_after);
}
