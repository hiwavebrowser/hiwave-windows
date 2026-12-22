use super::*;

// ---- 2026-08-05 live-session fix: <button> is a flow container ----
//
// Icon buttons (element children, no text) were collapsed to an opaque
// FormControl leaf stamped with the literal string "Button". These pin
// the three shapes. macOS-gated: Engine::new needs a GPU device (the
// macos CI leg runs these; see ua_form_control_defaults note).

#[cfg(target_os = "macos")]
fn build_button(children: Vec<Rc<Node>>) -> LayoutBox {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let button = Node::new(
        rustkit_dom::NodeId::new(1),
        NodeType::Element {
            tag_name: "button".into(),
            namespace: String::new(),
            attributes: rustkit_dom::AttrMap::new(),
        },
    );
    for c in children {
        button.append_child(c);
    }
    engine.lctx.build_layout_from_parent_style_and_path(
        &button,
        &[],
        &HashMap::new(),
        &[],
        None,
        &[],
        SiblingContext::SOLE.with_children(true),
        "button",
        &Cell::new(0),
        false,
    )
}

#[test]
#[cfg(target_os = "macos")]
fn icon_button_keeps_its_element_children() {
    let svg = Node::new(
        rustkit_dom::NodeId::new(2),
        NodeType::Element {
            tag_name: "svg".into(),
            namespace: String::new(),
            attributes: rustkit_dom::AttrMap::new(),
        },
    );
    let layout = build_button(vec![svg]);
    assert!(
        !matches!(layout.box_type, BoxType::FormControl(_)),
        "a button with element children must be a flow container, got FormControl leaf"
    );
}

#[test]
#[cfg(target_os = "macos")]
fn text_button_stays_a_widget_with_its_text() {
    let text = Node::new(rustkit_dom::NodeId::new(2), NodeType::Text("Buy It Now".into()));
    let layout = build_button(vec![text]);
    match layout.box_type {
        BoxType::FormControl(rustkit_layout::FormControlType::Button { ref label, .. }) => {
            assert_eq!(label, "Buy It Now");
        }
        ref other => panic!("text-only button should stay a FormControl leaf, got {other:?}"),
    }
}

#[test]
#[cfg(target_os = "macos")]
fn empty_button_has_no_placeholder_word() {
    let layout = build_button(vec![]);
    match layout.box_type {
        BoxType::FormControl(rustkit_layout::FormControlType::Button { ref label, .. }) => {
            assert_eq!(label, "", "empty button must not be stamped with a literal 'Button'");
        }
        ref other => panic!("empty button should stay a FormControl leaf, got {other:?}"),
    }
}
