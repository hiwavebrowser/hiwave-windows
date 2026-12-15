//! `RegExp.prototype.compile` (ES Annex B, on since #1681) matches V8, not the legacy RegExp
//! features proposal. The proposal (what test262's `annexB/built-ins/RegExp/prototype/compile/`
//! `this-subclass-instance.js` and `this-cross-realm-instance.js` assert) throws a TypeError for an
//! object made with a NewTarget other than its realm's %RegExp% or from another realm. V8 (Node
//! 25.8.1, measured: `new (class extends RegExp {})('a').compile('b')` recompiles) does not, and
//! throwing where Chrome recompiles can only break a site that works in Chrome. So Boa's compile
//! is left unrestricted and those two test262 files stay listed as FAIL in
//! trench/test262/expectations.txt (V8 parity; same choice as `regexp-legacy-statics`).

use rustkit_js::{JsRuntime, JsValue};

fn eval_string(rt: &mut JsRuntime, code: &str) -> String {
    match rt.evaluate_script(code).expect("evaluation succeeds") {
        JsValue::String(s) => s,
        other => panic!("{code}: expected a string, got {other:?}"),
    }
}

const TRY: &str = r#"function t(f) { try { return String(f()); } catch (e) { return e.name; } }"#;

#[test]
fn compile_recompiles_a_subclass_instance_as_v8_does() {
    let mut rt = JsRuntime::new().expect("runtime");
    rt.evaluate_script(TRY).expect("helper");
    rt.evaluate_script("class R extends RegExp {}").expect("subclass");
    assert_eq!(
        eval_string(
            &mut rt,
            "t(() => { var r = new R('a'); return r.compile('b', 'g') === r && r instanceof R && r.source + r.flags + r.test('b'); })"
        ),
        "bgtrue"
    );
    assert_eq!(
        eval_string(&mut rt, "t(() => RegExp.prototype.compile.call(new R('a'), 'c').source)"),
        "c"
    );
    // A RegExp made through Reflect.construct with another NewTarget recompiles too.
    assert_eq!(
        eval_string(&mut rt, "t(() => Reflect.construct(RegExp, ['a'], R).compile('d').source)"),
        "d"
    );
}

#[test]
fn compile_still_recompiles_a_plain_regexp() {
    let mut rt = JsRuntime::new().expect("runtime");
    rt.evaluate_script(TRY).expect("helper");
    assert_eq!(
        eval_string(
            &mut rt,
            "t(() => { var r = new RegExp('a'); return r.compile('b', 'g') === r && r.source + r.flags + r.test('b'); })"
        ),
        "bgtrue"
    );
    assert_eq!(eval_string(&mut rt, "t(() => RegExp('a').compile('c').source)"), "c");
    assert_eq!(eval_string(&mut rt, "t(() => /a/.compile('d').source)"), "d");
    // A regex literal evaluated twice makes two objects; both still compile.
    assert_eq!(
        eval_string(
            &mut rt,
            "t(() => { var s = ''; for (var i = 0; i < 2; i++) s += /x/.compile('y' + i).source; return s; })"
        ),
        "y0y1"
    );
    // Recompiling keeps the object compilable.
    assert_eq!(
        eval_string(&mut rt, "t(() => new RegExp('a').compile('b').compile('c').source)"),
        "c"
    );
}
