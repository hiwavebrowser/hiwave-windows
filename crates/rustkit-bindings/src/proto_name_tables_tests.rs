//! A page-supplied string must not find a member of `Object.prototype` in a table the bindings keep:
//! `constructor`, `toString`, `__proto__`, `hasOwnProperty` and `valueOf` are ordinary names (the createElement
//! family, #1649). Storage, the EventTarget listener table and `CSS.supports`' property tables were plain
//! object literals indexed with the page's string. Expected values are the specs' (Web Storage, DOM §2.7,
//! CSS Conditional); run by the `rustkit-bindings` unit suite (`cargo test -p rustkit-bindings --lib
//! proto_name_tables_tests`).
use super::*;

const NAMES: &str = "['constructor', 'toString', '__proto__', 'hasOwnProperty', 'valueOf']";

fn ev(script: &str) -> String {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    }
}

/// An absent key reads null, whatever its name (Web Storage getItem).
#[test]
fn storage_get_item_of_an_absent_object_prototype_name_is_null() {
    for store in ["localStorage", "sessionStorage"] {
        let got = ev(&format!("{NAMES}.map(function (n) {{ return String({store}.getItem(n)); }}).join()"));
        assert_eq!(got, "null,null,null,null,null", "{store}");
    }
}

/// Any key stores and reads back, `__proto__` included, and removing or clearing forgets it.
#[test]
fn storage_stores_an_object_prototype_name_as_a_key() {
    for store in ["localStorage", "sessionStorage"] {
        let got = ev(&format!(
            "var s = {store}, r = []; {NAMES}.forEach(function (n) {{ s.setItem(n, 'v-' + n); }}); \
             r.push(s.length); {NAMES}.forEach(function (n) {{ r.push(s.getItem(n)); }}); \
             s.removeItem('__proto__'); r.push(String(s.getItem('__proto__')), s.length); s.clear(); r.push(s.length, String(s.getItem('constructor'))); \
             r.join()"
        ));
        assert_eq!(
            got,
            "5,v-constructor,v-toString,v-__proto__,v-hasOwnProperty,v-valueOf,null,4,0,null",
            "{store}"
        );
    }
}

/// A stored empty string reads back as the empty string, not null (it was `|| null`); so does a key named ''.
#[test]
fn storage_keeps_an_empty_string_value_and_an_empty_key() {
    for store in ["localStorage", "sessionStorage"] {
        let got = ev(&format!(
            "var s = {store}; s.setItem('k', ''); s.setItem('', 'e'); \
             [s.getItem('k') === '', s.getItem('') === 'e', s.key(0) === 'k', s.key(1) === '', s.key(2) === null].join()"
        ));
        assert_eq!(got, "true,true,true,true,true", "{store}");
    }
}

/// A listener added for an event type named like an Object.prototype member hears the event (DOM §2.7).
#[test]
fn an_event_type_named_like_an_object_prototype_member_is_heard() {
    let got = ev(&format!(
        "var r = []; {NAMES}.forEach(function (n) {{ var c = 0, e = document.createElement('div'); \
           var f = function () {{ c++; }}; e.addEventListener(n, f); e.dispatchEvent(new Event(n)); \
           e.removeEventListener(n, f); e.dispatchEvent(new Event(n)); r.push(c); }}); r.join()"
    ));
    assert_eq!(got, "1,1,1,1,1");
}

/// `CSS.supports(name, value)` is a boolean, and false for a name that is no property.
#[test]
fn css_supports_an_object_prototype_name_is_false() {
    let got = ev(&format!(
        "{NAMES}.map(function (n) {{ try {{ return typeof CSS.supports(n, 'x') + ':' + CSS.supports(n, 'x'); }} catch (e) {{ return 'THROW'; }} }}).join() \
         + '|' + CSS.supports('display', 'block')"
    ));
    assert_eq!(
        got,
        "boolean:false,boolean:false,boolean:false,boolean:false,boolean:false|true"
    );
}

/// Keys come back in insertion order, and a removed key set again goes to the end (#1650 R1 nit 1). Web Storage
/// leaves the order to the implementation; this pins the choice.
#[test]
fn storage_keys_keep_insertion_order_across_remove_and_reset() {
    for store in ["localStorage", "sessionStorage"] {
        let got = ev(&format!(
            "var s = {store}; s.clear(); s.setItem('a', '1'); s.setItem('b', '2'); s.setItem('c', '3');              var r = [s.key(0) + s.key(1) + s.key(2)]; s.removeItem('b'); r.push(s.key(0) + s.key(1) + String(s.key(2)));              s.setItem('b', '4'); r.push(s.key(0) + s.key(1) + s.key(2)); s.setItem('a', '5'); r.push(s.key(0) + s.key(1) + s.key(2), s.length); r.join()"
        ));
        assert_eq!(got, "abc,acnull,acb,acb,3", "{store}");
    }
}
