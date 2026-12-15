//! IC-ADD-TRANSITION: a dictionary-mode (unique-shape) receiver gains properties IN PLACE (one
//! shape address before and after), so the add cache refuses it and every add takes the ordinary
//! [[Set]]. Pins that such adds at one warm site still land: values, key order, and the shape's
//! version moving once per add. Runs in `cargo test -p rustkit-js`.

use boa_engine::{Context, JsValue, Source};

#[test]
fn adds_to_a_dictionary_mode_receiver_land_in_place() {
    let mut context = Context::default();
    let eval = |context: &mut Context, src: &str| {
        context.eval(Source::from_bytes(src.as_bytes())).unwrap()
    };
    // Warm the site on ordinary objects (the cache records shared-shape adds), then run it on a
    // receiver made dictionary-mode by 1100 adds (Shape::TRANSITION_COUNT_MAX is 1024).
    eval(
        &mut context,
        "function add(o, v) { o.x = v; } for (var i = 0; i < 10; i++) add({}, i);",
    );
    let d: JsValue = eval(
        &mut context,
        "var d = { b: 2 }; for (var k = 0; k < 1100; k++) d['p' + k] = k; for (var k = 0; k < 1100; k++) delete d['p' + k]; d",
    );
    let d = d.as_object().unwrap().clone();
    let (addr0, v0) = d.diag_shape();
    assert!(
        v0.is_some(),
        "1100 adds should make the shape unique (dictionary mode)"
    );
    eval(&mut context, "add(d, 7);");
    let (addr1, v1) = d.diag_shape();
    assert_eq!(addr1, addr0, "an add to a unique shape is in place");
    assert_eq!(v1, v0.map(|v| v + 1));
    let got = eval(
        &mut context,
        "add(d, 8); d.y = 9; JSON.stringify(d) + ' ' + Object.keys(d).join(',')",
    );
    assert_eq!(
        got.to_string(&mut context).unwrap().to_std_string_escaped(),
        r#"{"b":2,"x":8,"y":9} b,x,y"#
    );
    assert_eq!(
        d.diag_shape(),
        (addr0, v0.map(|v| v + 2)),
        "a value write does not move the version; the add of y does"
    );
}

/// At the transition limit an add turns a shared shape into a NEW unique shape. Cached, the next
/// object with the same shared shape would be handed the first object's unique shape, and an
/// in-place add to one would then change the other's layout.
#[test]
fn an_add_that_goes_dictionary_mode_is_not_shared_by_the_cache() {
    let mut context = Context::default();
    let eval = |context: &mut Context, src: &str| {
        context.eval(Source::from_bytes(src.as_bytes())).unwrap()
    };
    eval(
        &mut context,
        "function make() { var o = {}; for (var k = 0; k < 1022; k++) o['p' + k] = k; return o; } \
         function add(o) { o.x = 1; } var a = make(), b = make(), c = make();",
    );
    let shape = |context: &mut Context, name: &str| {
        let value = eval(context, name);
        value.as_object().unwrap().diag_shape()
    };
    let before = shape(&mut context, "a");
    assert_eq!(before.1, None, "1022 adds should leave a shared shape");
    assert_eq!(shape(&mut context, "b"), before, "a and b should share it");
    eval(&mut context, "add(a); add(b); add(c);");
    let (a, b) = (shape(&mut context, "a"), shape(&mut context, "b"));
    assert!(a.1.is_some(), "the 1023rd add should go dictionary mode");
    assert_ne!(a.0, b.0, "two objects were handed one unique shape");
    let got = eval(
        &mut context,
        "a.y = 2; 'y' in b ? 'b sees a.y' : Object.keys(b).length + ' ' + b.x",
    );
    assert_eq!(
        got.to_string(&mut context).unwrap().to_std_string_escaped(),
        "1023 1"
    );
}
