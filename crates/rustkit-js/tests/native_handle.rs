//! Native handles (DOM-NODE-TABLE): a JS object owning a Rust value. The value lives while
//! script can reach the object, and is dropped after the object is collected, at the runtime's
//! next entry point, never inside the collection (`rustkit_js::handle`).
//!
//! Runs in `cargo test -p rustkit-js` (CI and the batch gate).

use rustkit_js::{handle, JsRuntime, JsValue};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

fn runtime_with_handles() -> (JsRuntime, Rc<RefCell<Vec<Weak<String>>>>) {
    let mut rt = JsRuntime::new().expect("runtime");
    let made = Rc::new(RefCell::new(Vec::new()));
    let seen = made.clone();
    rt.register_handle_function(
        "__handle",
        1,
        Box::new(move |args| match args.first() {
            Some(JsValue::String(s)) => {
                let value = Rc::new(s.clone());
                seen.borrow_mut().push(Rc::downgrade(&value));
                Some(Box::new(value))
            }
            _ => None,
        }),
    )
    .expect("register");
    (rt, made)
}

fn collect() {
    boa_gc::force_collect();
    boa_gc::force_collect();
}

#[test]
fn a_held_handle_keeps_its_value_and_a_dropped_one_releases_it_after_the_collection() {
    let (mut rt, made) = runtime_with_handles();
    rt.evaluate_script("globalThis.kept = __handle('kept'); __handle('dropped'); typeof kept").unwrap();
    let (kept, dropped) = (made.borrow()[0].clone(), made.borrow()[1].clone());
    collect();
    // Collected, but not dropped inside the collection: queued until the next entry point.
    assert_eq!(kept.strong_count(), 1);
    assert_eq!(dropped.strong_count(), 1, "the value was dropped inside the collection");
    assert!(handle::pending_release() >= 1);
    rt.evaluate_script("1").unwrap();
    assert_eq!(dropped.strong_count(), 0, "the collected handle's value was not released");
    assert_eq!(kept.strong_count(), 1, "a handle script holds lost its value");
    rt.evaluate_script("kept = null; 1").unwrap();
    collect();
    rt.evaluate_script("1").unwrap();
    assert_eq!(kept.strong_count(), 0);
}

#[test]
fn a_handle_is_an_opaque_object_and_none_answers_null() {
    let (mut rt, _made) = runtime_with_handles();
    match rt.evaluate_script("var h = __handle('x'); [typeof h, Object.keys(h).length, Object.getPrototypeOf(h), __handle(1)].join('|')").unwrap() {
        JsValue::String(s) => assert_eq!(s, "object|0||"),
        other => panic!("{other:?}"),
    }
}

/// A dropped runtime's objects are freed by the thread's next collection (boa_gc frees nothing
/// outside one), and their values released after it.
#[test]
fn dropping_the_runtime_releases_every_value() {
    let (mut rt, made) = runtime_with_handles();
    rt.evaluate_script("globalThis.a = __handle('a'); globalThis.b = __handle('b'); 1").unwrap();
    drop(rt);
    collect();
    handle::release_collected();
    assert!(made.borrow().iter().all(|w| w.strong_count() == 0));
}

/// A handle function is a host function: past the script budget it is refused before it runs,
/// with an error script cannot catch (as `register_host_function`'s are; `refuse_past_deadline`).
#[test]
fn a_handle_function_is_refused_past_the_script_budget() {
    let (mut rt, made) = runtime_with_handles();
    rt.set_execution_deadline(Some(std::time::Instant::now() - std::time::Duration::from_millis(1)));
    let result = rt.evaluate_script("try { __handle('late'); 'ran' } catch (e) { 'caught' }");
    assert!(result.is_err(), "the call past the budget was not refused: {result:?}");
    assert!(made.borrow().is_empty(), "the handle function ran past the budget");
    rt.set_execution_deadline(None);
    rt.evaluate_script("__handle('after'); 1").unwrap();
    assert_eq!(made.borrow().len(), 1);
}
