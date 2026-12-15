//! #1572 R1 nit (Prometheus): `JsPromise::mark_as_handled` (vendored Boa, `promise-mark-handled`)
//! reports an already-rejected, not-yet-handled promise to the host as handled (the `Handle`
//! operation, `PerformPromiseThen` 11.c), exactly once, and nothing for a pending or an
//! already-handled one. The rejection tracker depends on that `Handle` to take a promise that
//! rejected before the engine marked it off its pending list. Runs in `cargo test -p rustkit-js`.

use boa_engine::builtins::promise::{OperationType, Promise};
use boa_engine::context::HostHooks;
use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsNativeError, JsObject};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct Recording(RefCell<Vec<&'static str>>);

impl HostHooks for Recording {
    fn promise_rejection_tracker(
        &self,
        _promise: &JsObject<Promise>,
        operation: OperationType,
        _context: &mut Context,
    ) {
        self.0.borrow_mut().push(match operation {
            OperationType::Reject => "reject",
            OperationType::Handle => "handle",
        });
    }
}

#[test]
fn marking_a_rejected_promise_handled_reports_it_handled_once() {
    let hooks = Rc::new(Recording::default());
    let context = &mut Context::builder()
        .host_hooks(hooks.clone())
        .build()
        .expect("context");

    let rejected =
        JsPromise::reject(JsNativeError::typ().with_message("x"), context).expect("reject");
    assert_eq!(
        *hooks.0.borrow(),
        ["reject"],
        "a rejected promise with no handler is reported"
    );
    rejected.mark_as_handled(context);
    assert_eq!(
        *hooks.0.borrow(),
        ["reject", "handle"],
        "marking it handled reports it handled"
    );
    rejected.mark_as_handled(context);
    assert_eq!(
        *hooks.0.borrow(),
        ["reject", "handle"],
        "a second mark reports nothing"
    );

    // A pending promise marked handled, then rejected: no report at all (it is handled).
    let (pending, resolvers) = JsPromise::new_pending(context);
    pending.mark_as_handled(context);
    resolvers
        .reject
        .call(&boa_engine::JsValue::undefined(), &[], context)
        .expect("reject");
    assert_eq!(
        *hooks.0.borrow(),
        ["reject", "handle"],
        "a promise marked while pending is never reported"
    );
}
