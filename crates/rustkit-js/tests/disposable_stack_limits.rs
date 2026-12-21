//! A runtime-limit error (here the loop-iteration limit) inside an `AsyncDisposableStack` disposer is not a
//! catchable script error: `into_opaque` refuses it. It must surface to the host from `disposeAsync` instead of
//! being swallowed, which left the returned promise pending with no error anywhere. Chrome has no such limit,
//! so this is an engine-limit test, not a Chrome pin.
//!
//! Run by `cargo test -p rustkit-js --test disposable_stack_limits`, the rustkit-js integration suite (the
//! gate's crate-suites stage).

use rustkit_js::JsRuntime;

#[test]
fn a_runtime_limit_in_a_disposer_reaches_the_host_instead_of_leaving_the_promise_pending() {
    let mut rt = JsRuntime::new().unwrap();
    rt.set_loop_iteration_limit(10_000);
    let result = rt.evaluate_script(
        "var s = new AsyncDisposableStack(); s.defer(function () { while (true) {} }); \
         s.disposeAsync().then(() => 'resolved', () => 'rejected');",
    );
    let err = result.expect_err("the loop limit must reach the host, not vanish");
    assert!(err.to_string().contains("RuntimeLimitError"), "{err}");
}
