//! HOST-STACK-LAZY (#1626 R1): the recorder keeps a strong handle to each re-entered function, so an
//! entry stranded by a panic would keep that function, and its realm, alive. The engine catches
//! panics around its binding calls (`catch_unwind` in rustkit-engine), above any host call, so a
//! panic inside `JsObject::call` must leave the recorder's frames and the re-entry count where they
//! were. Arming is process-wide, so this is the only test in its binary. Runs in the rustkit-js crate
//! suite (`cargo test -p rustkit-js`, gate stage 1).

use boa_engine::{host_stack, js_string, Context, JsValue, NativeFunction, Source};

#[test]
fn a_panic_caught_around_a_host_call_leaves_no_host_frame() {
    host_stack::set_host_stack_armed(true);
    let mut context = Context::default();
    context
        .register_global_callable(
            js_string!("boom"),
            0,
            NativeFunction::from_fn_ptr(|_, _, _| panic!("binding panicked")),
        )
        .unwrap();
    context.eval(Source::from_bytes("function f() { boom(); }")).unwrap();
    let f = context.global_object().get(js_string!("f"), &mut context).unwrap();
    let f = f.as_object().unwrap().clone();
    let before = host_stack::host_stack_depths(&context);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        f.call(&JsValue::undefined(), &[], &mut context)
    }));
    assert!(caught.is_err(), "boom() must panic");
    assert_eq!(
        host_stack::host_stack_depths(&context),
        before,
        "(recorder frames, host re-entry count) after a panic caught around the call"
    );
}
