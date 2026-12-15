//! The custom-element registry is a table keyed by page-supplied names: `constructor`, `toString`, `__proto__`,
//! `hasOwnProperty` and `valueOf` must be no definition in it, with or without a custom element defined (the
//! same class as `proto_name_tables_tests`). Expected values are Chrome's (an unknown name is a plain unknown
//! element, `customElements.get` answers `undefined`). Run by the `rustkit-bindings` unit suite
//! (`cargo test -p rustkit-bindings --lib proto_name_registry_tests`).
use super::*;

fn ev(script: &str) -> String {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    }
}

/// Once any custom element is defined, an Object.prototype name is still no definition: `createElement` runs no
/// constructor and reports no error (the inherited member was "constructed", threw, and was reported), `get`
/// answers undefined, and a defined element still works.
#[test]
fn an_object_prototype_name_is_no_custom_element_definition() {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    let got = match b
        .evaluate(
            "class A extends HTMLElement {} customElements.define('x-a', A);              var names = ['constructor', 'toString', '__proto__', 'hasOwnProperty', 'valueOf'], r = [];              names.forEach(function (n) { var e = document.createElement(n); r.push(String(customElements.get(n)) + ':' + (e instanceof A)); });              r.push((document.createElement('x-a') instanceof A) + ',' + (customElements.get('x-a') === A)); r.join('|')",
        )
        .unwrap()
    {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    };
    assert_eq!(got, "undefined:false|undefined:false|undefined:false|undefined:false|undefined:false|true,true");
    assert_eq!(b.take_reported_errors(), Vec::<String>::new());
}

/// `whenDefined` of such a name rejects (it is not a valid custom element name) and `define` of one throws,
/// whatever else is defined.
#[test]
fn when_defined_and_define_of_an_object_prototype_name_reject() {
    let got = ev("class A extends HTMLElement {} customElements.define('x-a', A); var r = []; \
         try { customElements.define('constructor', class extends HTMLElement {}); r.push('defined'); } catch (e) { r.push(e.name); } \
         r.push(typeof customElements.whenDefined('toString').then); r.join()");
    assert_eq!(got, "SyntaxError,function");
}
