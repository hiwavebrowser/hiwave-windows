//! A runtime-limit error raised inside a promise job (an `async` function after its first `await`, a `.then`
//! handler) must fail the script or turn that drained the
//! job. `evaluate` kept the job error only if its text held a lowercase "limit"; the engine's limit errors read
//! "RuntimeLimitError: ...", so the error was dropped and the script value came back `Ok`. The job itself
//! stopped either way, so nothing hung; the page just never learned of it.
//!
//! Run by `cargo test -p rustkit-js --test job_errors`, the rustkit-js integration suite (the gate's
//! crate-suites stage). Engine-limit behaviour: Chrome has no loop limit, so there is no Chrome pin.

use rustkit_js::{JsRuntime, JsValue};

fn limited() -> JsRuntime {
    let mut rt = JsRuntime::new().unwrap();
    rt.set_loop_iteration_limit(10_000);
    rt
}

fn assert_limit(result: Result<JsValue, rustkit_js::JsError>, what: &str) {
    let err = result.expect_err(what);
    assert!(err.to_string().contains("RuntimeLimitError"), "{what}: {err}");
}

#[test]
fn a_loop_in_an_async_function_after_an_await_fails_the_script() {
    let mut rt = limited();
    assert_limit(
        rt.evaluate_script("(async function () { await 0; while (true) {} })(); 1"),
        "the limit hit after an await must reach the host",
    );
    // The runtime is still usable.
    assert!(matches!(rt.evaluate_script("1 + 1"), Ok(JsValue::Number(n)) if n == 2.0));
}

#[test]
fn a_loop_in_a_then_handler_fails_the_script() {
    let mut rt = limited();
    assert_limit(
        rt.evaluate_script("Promise.resolve().then(() => { while (true) {} }); 1"),
        "the limit hit in a .then handler must reach the host",
    );
}

#[test]
fn a_loop_in_a_job_fails_a_host_turn() {
    let mut rt = limited();
    assert_limit(
        rt.evaluate_host_turn("Promise.resolve().then(() => { while (true) {} }); return 1;", &[]),
        "the limit hit in a job must fail the turn that drained it",
    );
}

/// An ordinary rejection in a job is the page's (an `unhandledrejection`), not a failure of the script.
#[test]
fn a_rejection_in_a_job_does_not_fail_the_script() {
    let mut rt = limited();
    assert!(rt.evaluate_script("Promise.resolve().then(() => { throw new Error('limit') }); 1").is_ok());
}
