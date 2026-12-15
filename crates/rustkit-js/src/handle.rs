//! Native handles (DOM-NODE-TABLE): a JavaScript object that owns a Rust value for as long as the
//! object lives.
//!
//! The embedder registers a function (`JsRuntime::register_handle_function`) that answers with a
//! Rust value, for example an `Rc<Node>` the page's wrapper of a node must keep alive. Script gets
//! an opaque object carrying it. When the collector finds the object unreachable, its value is not
//! dropped inside the collection. `Finalize` moves it to this thread's release queue, and the
//! runtime drops the queue at its next entry point (`release_collected`). A value's drop then never
//! runs while boa_gc is marking or sweeping, whatever that drop does.

use std::any::Any;
use std::cell::RefCell;

use boa_engine::gc::{Finalize, Trace, empty_trace};
use boa_engine::object::JsData;

thread_local! {
    /// Values whose handles were collected, waiting to be dropped outside the collection.
    static RELEASED: RefCell<Vec<Box<dyn Any>>> = const { RefCell::new(Vec::new()) };
}

/// The data of a handle object.
pub(crate) struct NativeHandle {
    payload: RefCell<Option<Box<dyn Any>>>,
}

// SAFETY: the payload is a Rust value the embedder made; it holds no `Gc` pointer (the
// embedder's types live outside the collected heap; see the module docs), so there is nothing
// to trace.
unsafe impl Trace for NativeHandle {
    empty_trace!();
}

impl JsData for NativeHandle {}

impl NativeHandle {
    pub(crate) fn new(payload: Box<dyn Any>) -> Self {
        Self { payload: RefCell::new(Some(payload)) }
    }
}

impl Finalize for NativeHandle {
    fn finalize(&self) {
        // Called for an unreachable handle before the sweep, or when its box is dropped outside
        // a collection; either way the value only moves to the queue here.
        if let Ok(mut slot) = self.payload.try_borrow_mut() {
            if let Some(value) = slot.take() {
                RELEASED.with(|q| q.borrow_mut().push(value));
            }
        }
    }
}

/// Drop the values of the handles collected so far. Returns how many were dropped. Called by the
/// runtime at its entry points, never during a collection.
pub fn release_collected() -> usize {
    let released = RELEASED.with(|q| std::mem::take(&mut *q.borrow_mut()));
    let n = released.len();
    drop(released);
    n
}

/// How many values wait in the release queue (a test's count).
pub fn pending_release() -> usize {
    RELEASED.with(|q| q.borrow().len())
}
