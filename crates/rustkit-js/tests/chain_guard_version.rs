//! ChainGuard (IC-ADD-TRANSITION / IC-PROTO-CHAIN): Boa adds a property to a dictionary-mode
//! (unique-shape) object IN PLACE, keeping the shape's address, so a cache guarding on that shape
//! also records the shape's in-place change count (`version`, a u64). The version must move on an
//! in-place add, and only then: a value write changes no layout and must not move it (a guarded get
//! reads the value from the slot every time), and a shared shape has none (its address names its
//! layout). Runs in `cargo test -p rustkit-js` (CI and the batch).

use boa_engine::{Context, JsValue, Source};

fn eval(context: &mut Context, src: &str) -> JsValue {
    context.eval(Source::from_bytes(src.as_bytes())).unwrap()
}

#[test]
fn a_unique_shapes_version_moves_on_an_in_place_add_and_only_then() {
    let mut context = Context::default();
    // Object.prototype is unique-shaped from realm setup (Shape::default is unique).
    let object_prototype = context.intrinsics().constructors().object().prototype();
    let (addr0, v0) = object_prototype.diag_shape();
    assert!(v0.is_some(), "Object.prototype should be unique-shaped");
    eval(&mut context, "Object.prototype.zzGuard = 1; 1");
    let (addr1, v1) = object_prototype.diag_shape();
    assert_eq!(
        addr1, addr0,
        "an in-place add keeps the unique shape's address (the case the version is for)"
    );
    assert_eq!(v1, v0.map(|v| v + 1), "an in-place add moves the version");
    eval(&mut context, "Object.prototype.zzGuard = 2; 1");
    assert_eq!(
        object_prototype.diag_shape(),
        (addr1, v1),
        "a value write moves neither address nor version"
    );
    // A delete makes a new unique shape: the address moves (the version need not).
    eval(&mut context, "delete Object.prototype.zzGuard; 1");
    assert_ne!(
        object_prototype.diag_shape().0,
        addr1,
        "a delete makes a new shape"
    );

    // A shared shape has no version: every change to it is another shape.
    let shared = eval(&mut context, "({ a: 1 })");
    let shared = shared.as_object().unwrap();
    assert_eq!(shared.diag_shape().1, None, "an object literal's shape is shared");
}
