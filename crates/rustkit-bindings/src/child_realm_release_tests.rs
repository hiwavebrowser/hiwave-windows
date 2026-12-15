//! REALM-LEAK-FIX: a child document dropped with `drop_child` is freed by
//! the next collection (MEM-SPEEDO, docs/diagnostics/2026-11-30/mem_speedo/).
//!
//! A frame's document lives in a realm of its parent's runtime; the realm's
//! natives hold the child's DOM host, and the host holds the `Document`. So
//! the `Document` is released exactly when the realm is collected. Before
//! this fix no child realm was ever collected. Two things held each one:
//! Boa's root shape kept every realm's prototypes as keys of its
//! prototype-transition cache, and the bindings' cross-realm
//! `SHARED.eventProtos` kept every realm's `Event.prototype`.
//!
//! Runs in `cargo test -p rustkit-bindings --lib` (CI and the batch gate).

use super::*;
use std::rc::Weak;

const PARENT: &str = "<html><body><p id=p>parent</p></body></html>";
const CHILD: &str = "<html><body><div id=c>child</div><script></script></body></html>";

fn collect() {
    boa_gc::force_collect();
    boa_gc::force_collect();
}

fn parent() -> DomBindings {
    let parent = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    parent.set_document(Rc::new(Document::parse_html(PARENT).unwrap())).unwrap();
    parent
}

/// A child with a document, whose script dispatched an event in it (the
/// event machinery is what registers the realm's `Event.prototype`).
fn child_of(parent: &DomBindings) -> (DomBindings, Weak<Document>) {
    let child = parent.new_child().unwrap();
    let doc = Rc::new(Document::parse_html(CHILD).unwrap());
    let probe = Rc::downgrade(&doc);
    child.set_document(doc).unwrap();
    child
        .evaluate(
            "var c = document.getElementById('c'); var heard = 0;\
             c.addEventListener('ping', function () { heard++; });\
             c.dispatchEvent(new Event('ping')); heard;",
        )
        .unwrap();
    (child, probe)
}

#[test]
fn a_dropped_child_document_is_released() {
    let parent = parent();
    let (child, probe) = child_of(&parent);
    assert!(parent.drop_child(child));
    collect();
    assert_eq!(probe.strong_count(), 0, "the dropped child's document is still held after a collection");
}

#[test]
fn every_dropped_child_document_is_released() {
    let parent = parent();
    let probes: Vec<Weak<Document>> = (0..5)
        .map(|_| {
            let (child, probe) = child_of(&parent);
            assert!(parent.drop_child(child));
            probe
        })
        .collect();
    collect();
    let live = probes.iter().filter(|p| p.strong_count() > 0).count();
    assert_eq!(live, 0, "{live} of 5 dropped child documents are still held");
}

/// What the release must not break: an event made in a live child and
/// dispatched in the parent is still a real event there (`isRealEvent`
/// reads every live realm's `Event.prototype`), after another child was
/// dropped and collected. Chrome 148: `true:true` (an event constructed in
/// a same-origin frame, `preventDefault()` in a parent listener, then
/// `defaultPrevented` and the `dispatchEvent` result read in the parent:
/// recorded with the parity oracle's pinned binary, see the PR).
#[test]
fn a_live_childs_event_stays_real_in_the_parent_after_another_child_is_dropped() {
    let parent = parent();
    let (gone, probe) = child_of(&parent);
    assert!(parent.drop_child(gone));
    collect();
    assert_eq!(probe.strong_count(), 0);
    let (live, _) = child_of(&parent);
    parent.expose_window("child", &live).unwrap();
    let got = parent
        .evaluate(
            "var p = document.getElementById('p');\
             p.addEventListener('x', function (e) { e.preventDefault(); });\
             var ev = new child.Event('x', { cancelable: true });\
             var r = p.dispatchEvent(ev); ev.defaultPrevented + ':' + !r;",
        )
        .unwrap();
    assert!(matches!(got, JsValue::String(ref s) if s == "true:true"), "{got:?}");
}
