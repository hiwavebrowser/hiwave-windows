use super::*;

// ---- the side table's lifetime is part of the side table ----
//
// Prometheus's #110 R1 must-fix. NodeId is PER-DOCUMENT: every Document
// restarts its counter at 1. An edit_states entry surviving a navigation
// is therefore read as the NEW page's node with the same raw id — the
// previous page's typed text painted into a fresh control, with
// first-focus seeding skipped because the key already exists. The
// original code carried a doc comment claiming reload dropped the map;
// it did not.

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn typed_text_does_not_survive_a_navigation_into_the_next_page() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("view");

    // Page one: type into a field.
    let doc1 = std::rc::Rc::new(
        Document::parse_html(r#"<html><body><input name="q"></body></html>"#).expect("parse"),
    );
    fn first_input(n: &std::rc::Rc<Node>) -> Option<std::rc::Rc<Node>> {
        if let NodeType::Element { tag_name, .. } = &n.node_type {
            if tag_name.eq_ignore_ascii_case("input") {
                return Some(n.clone());
            }
        }
        n.children().iter().find_map(first_input)
    }
    let input1 = first_input(&doc1.root()).expect("input");
    {
        let view = engine.views.get_mut(&id).expect("view");
        view.document = Some(doc1.clone());
        view.lay.focused_node.set(Some(input1.id));
        view.lay.edit_states.borrow_mut().insert(
            input1.id.raw(),
            rustkit_dom::forms::TextEditState::with_value("secret"),
        );
    }
    assert_eq!(
        engine.edit_value_in(id, input1.id.raw()).unwrap().0,
        "secret"
    );

    // Navigate through the REAL path. load_html shares the document
    // replacement code with load_url and needs no network, so this
    // exercises production rather than re-implementing it in the test —
    // the distinction that let the node_id bug pass a green suite.
    engine
        .load_html(id, r#"<html><body><input name="other"></body></html>"#)
        .expect("load_html");

    // The next document's first input reuses the same raw NodeId. If the
    // map survived, this reads back "secret" — the previous page's typed
    // text, in a control the user has never touched.
    let doc2 = engine.views.get(&id).unwrap().document.clone().unwrap();
    let input2 = first_input(&doc2.root()).expect("input");
    assert_eq!(
        input2.id.raw(),
        input1.id.raw(),
        "precondition: NodeId is per-document, so the ids DO collide — \
         that collision is exactly why the map must be cleared"
    );
    assert_eq!(
        engine.edit_value_in(id, input2.id.raw()),
        None,
        "the new page's control must have no inherited value"
    );
    assert_eq!(engine.focused_node(id), None, "focus must not survive either");
}
