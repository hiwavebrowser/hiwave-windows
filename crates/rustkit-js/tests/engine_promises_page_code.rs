//! #1572 R1 HOLD (Prometheus): marking the engine's own module promises handled must run no page
//! code and must not be defeated by it. The first version gave each a do-nothing `catch`, and
//! `catch` is `then`, which reads the page's `Promise.prototype.constructor` and
//! `Promise[Symbol.species]` (SpeciesConstructor, NewPromiseCapability): a page getter ran on every
//! module root's load and evaluation (twice for a module that evaluates; develop: never), and a
//! page that made the constructor unusable made `catch` throw, so the engine's promise stayed
//! unhandled and a failing module script also came out as an unhandled rejection. HTML's "mark as
//! handled" and the spec's own module promises set `[[PromiseIsHandled]]` with no derived promise.
//!
//! Runs in `cargo test -p rustkit-js` (CI and the batch).

use rustkit_js::{JsRuntime, JsValue, ModuleState};

fn run_root(rt: &mut JsRuntime, url: &str, source: &str) -> ModuleState {
    let handle = rt.begin_module(url, source).expect("begin_module");
    let mut state = rt.poll_module(&handle);
    for _ in 0..10 {
        if !matches!(state, ModuleState::Loading | ModuleState::Evaluating) {
            break;
        }
        if let Some(asked) = rt.take_module_requests().into_iter().next() {
            rt.supply_module(&asked, Err("status 404".into()));
        }
        state = rt.poll_module(&handle);
    }
    state
}

fn number(rt: &mut JsRuntime, expr: &str) -> f64 {
    match rt.evaluate_script(expr) {
        Ok(JsValue::Number(n)) => n,
        other => panic!("{expr}: {other:?}"),
    }
}

fn rejection_reports(rt: &mut JsRuntime) -> usize {
    rt.take_error_reports()
        .into_iter()
        .filter(|r| r.rejection)
        .count()
}

const SPECIES_GETTER: &str = "globalThis.seen = 0; \
    Object.defineProperty(Promise, Symbol.species, { configurable: true, get: function () { seen++; return Promise; } }); 1";

#[test]
fn a_module_root_reads_no_page_species_getter() {
    // Every case runs; the failures are reported together (Prometheus's nit on #1572).
    let mut wrong = Vec::new();
    for (name, source) in [
        ("ok.js", "export const a = 1;"),
        ("bad.js", "import './missing.js';"),
    ] {
        let mut rt = JsRuntime::new().expect("runtime");
        rt.set_module_base("https://site.test/page/index.html");
        rt.set_error_reports(true, true);
        rt.evaluate_script(SPECIES_GETTER).expect("setup");
        let _ = run_root(&mut rt, &format!("https://site.test/page/{name}"), source);
        let seen = number(&mut rt, "seen");
        let rejections = rejection_reports(&mut rt);
        if seen != 0.0 || rejections != 0 {
            wrong.push(format!(
                "{name}: species getter called {seen} times, {rejections} rejection reports"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_page_without_a_usable_promise_constructor_gets_no_false_unhandled_rejection() {
    // Every case runs; the failures are reported together (Prometheus's nit on #1572).
    let mut wrong = Vec::new();
    for (name, source) in [
        ("bad.js", "import './missing.js';"),
        ("throws.js", "throw new Error('x');"),
    ] {
        let mut rt = JsRuntime::new().expect("runtime");
        rt.set_module_base("https://site.test/page/index.html");
        rt.set_error_reports(true, true);
        rt.evaluate_script(
            "globalThis.seen = 0; Object.defineProperty(Promise.prototype, 'constructor', \
             { configurable: true, get: function () { seen++; return 5; } }); 1",
        )
        .expect("setup");
        let state = run_root(&mut rt, &format!("https://site.test/page/{name}"), source);
        let seen = number(&mut rt, "seen");
        let rejections = rejection_reports(&mut rt);
        if !matches!(state, ModuleState::Failed(_) | ModuleState::Threw(_))
            || seen != 0.0
            || rejections != 0
        {
            wrong.push(format!("{name}: {state:?}, constructor getter called {seen} times, {rejections} rejection reports"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
