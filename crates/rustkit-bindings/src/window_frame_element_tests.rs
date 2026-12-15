//! Row WINDOW-FRAME-ELEMENT: `window.frameElement` (HTML §7.2.3).
//! vk.com's core SPA chunk reads the bare name `frameElement` and died with
//! a ReferenceError on HiWave, where only a frame's window had it.
//!
//! Chrome 148 (measurement seat, the row's probe): in a top-level browsing
//! context `window.frameElement === null` and `'frameElement' in window`
//! is true; in a same-origin child it is the iframe element.

use super::*;

const PARENT: &str = "<html><body><iframe id=f width=120 height=40></iframe></body></html>";

fn ev(b: &DomBindings, script: &str) -> String {
    match b.evaluate(script) {
        Ok(JsValue::String(s)) => s,
        Ok(other) => format!("{other:?}"),
        Err(e) => format!("ERROR {e}"),
    }
}

fn page() -> (DomBindings, Rc<Document>) {
    let page = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    let doc = Rc::new(Document::parse_html(PARENT).unwrap());
    page.set_document(doc.clone()).unwrap();
    (page, doc)
}

#[test]
fn a_top_level_windows_frame_element_is_null() {
    let (page, _doc) = page();
    assert_eq!(ev(&page, "String(window.frameElement === null)"), "true");
    assert_eq!(ev(&page, "String('frameElement' in window)"), "true");
    // The bare name resolves (vk.com's read), and to null.
    assert_eq!(ev(&page, "String(frameElement)"), "null");
}

#[test]
fn a_same_origin_frames_frame_element_is_its_iframe() {
    let (page, doc) = page();
    page.enable_frames().unwrap();
    page.scan_frames().unwrap();
    let node = doc.get_element_by_id("f").unwrap().id.raw();
    let _ = page.take_frame_requests();
    let child = page.new_child().unwrap();
    child
        .set_document(Rc::new(Document::parse_html("<html><body>child</body></html>").unwrap()))
        .unwrap();
    assert!(page.attach_frame(node, &child).unwrap());
    assert_eq!(ev(&child, "String(frameElement === parent.document.getElementById('f'))"), "true");
    // The parent stays a top-level window.
    assert_eq!(ev(&page, "String(window.frameElement === null)"), "true");
}
