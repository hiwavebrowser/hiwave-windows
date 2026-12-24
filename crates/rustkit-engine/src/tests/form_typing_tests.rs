use super::*;

// ---- typing into web forms: routing keys to the orphaned text model ----
//
// rustkit-dom's TextEditState (insert/delete/caret/selection, ~2000
// lines) had only test callers, and the engine's key handler was
// cfg(windows). These tests go through the PRODUCTION layout path on
// purpose: an earlier version of this change stamped node_id only on the
// general element branch, and form controls return before reaching it —
// so hit testing an <input> reported no node and focus silently could
// never work. Hand-built layout boxes passed anyway. Only building from
// real HTML catches it.

#[cfg(all(target_os = "macos", feature = "headless"))]
fn engine_with_html(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("headless view");
    let doc = std::rc::Rc::new(Document::parse_html(html).expect("parse"));
    let layout = engine.build_layout_for_view(id, &doc, &[]);
    let view = engine.views.get_mut(&id).expect("view");
    view.document = Some(doc);
    view.layout = Some(Rc::new(layout));
    (engine, id)
}

/// Walk a layout tree collecting every box that carries a node id.
#[cfg(all(target_os = "macos", feature = "headless"))]
fn boxes_with_nodes(b: &LayoutBox, out: &mut Vec<(usize, BoxType)>) {
    if let Some(n) = b.node_id {
        out.push((n, b.box_type.clone()));
    }
    for c in &b.children {
        boxes_with_nodes(c, out);
    }
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_form_control_box_built_from_real_html_carries_its_node_id() {
    // THE REGRESSION TEST for the bug above: form controls take an early
    // return, so they need their own identity stamp.
    let (engine, id) = engine_with_html(r#"<html><body><input type="text"></body></html>"#);
    let layout = engine.views.get(&id).unwrap().layout.as_ref().unwrap();
    let mut found = Vec::new();
    boxes_with_nodes(layout, &mut found);
    assert!(
        found
            .iter()
            .any(|(_, bt)| matches!(bt, BoxType::FormControl(_))),
        "the <input>'s FormControl box must carry a node_id; without it a \
         hit test finds a rectangle with no element and focus cannot resolve"
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn viewport_relative_font_sizes_resolve_against_the_views_viewport() {
    // Layout reads font-size only as Px and falls back to 16px on
    // anything else, so `font-size: 4.1vw` (facebook's headline) and
    // every calc()/clamp() over vw painted at 16px.
    let (engine, id) = engine_with_html(
        r#"<html><body>
        <p style="font-size: 5vw">vw</p>
        <p style="font-size: 10vh">vh</p>
        <p style="font-size: 5vmin">vmin</p>
        <p style="font-size: calc(2vw + 4px)">calc</p>
        <p style="font-size: clamp(10px, 4vw, 100px)">clamp</p>
        <p style="font-size: min(5vw, 30px)">min</p>
        <div style="font-size: 20px"><p style="font-size: calc(50% + 1vw)">pct</p></div>
        </body></html>"#,
    );
    let layout = engine.views.get(&id).unwrap().layout.as_ref().unwrap();
    fn size_of(b: &LayoutBox, text: &str) -> Option<rustkit_css::Length> {
        if matches!(&b.box_type, BoxType::Text(t) if t.trim() == text) {
            return Some(b.style.font_size.clone());
        }
        b.children.iter().find_map(|c| size_of(c, text))
    }
    // The view is 800x600.
    for (text, px) in [
        ("vw", 40.0),
        ("vh", 60.0),
        ("vmin", 30.0),
        ("calc", 20.0),
        ("clamp", 32.0),
        ("min", 30.0),
        ("pct", 18.0),
    ] {
        assert_eq!(
            size_of(layout, text),
            Some(rustkit_css::Length::Px(px)),
            "font-size of {text:?}"
        );
    }
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn typing_into_a_focused_input_changes_what_layout_renders() {
    let (mut engine, id) =
        engine_with_html(r#"<html><body><input type="text" value="ab"></body></html>"#);

    // Focus the input by NodeId taken from the built layout, not invented.
    let node_raw = {
        let layout = engine.views.get(&id).unwrap().layout.as_ref().unwrap();
        let mut found = Vec::new();
        boxes_with_nodes(layout, &mut found);
        found
            .iter()
            .find(|(_, bt)| matches!(bt, BoxType::FormControl(_)))
            .expect("form control box")
            .0
    };
    engine.views.get_mut(&id).unwrap().lay.focused_node.set(
        Some(rustkit_dom::NodeId::new(node_raw)));
    let view = engine.views.get_mut(&id).unwrap();
    view.lay.edit_states.borrow_mut().insert(
        node_raw,
        rustkit_dom::forms::TextEditState::with_value("ab"),
    );
    view.lay.edit_states.borrow().get(&node_raw).unwrap().move_to_end(false);

    // 'c' (no modifiers) must insert.
    assert!(engine.handle_text_key(id, 0, "c", false, false, false));
    assert_eq!(engine.edit_value_in(id, node_raw).unwrap().0, "abc");

    // Backspace (VK 0x08) must delete.
    assert!(engine.handle_text_key(id, 0x08, "", false, false, false));
    assert_eq!(engine.edit_value_in(id, node_raw).unwrap().0, "ab");

    // And the change must reach LAYOUT — the DOM attribute still says
    // "ab" forever (there is no set_attribute), so if layout did not read
    // through edit state the typed text would be invisible.
    engine
        .views
        .get(&id)
        .unwrap()
        .lay.edit_states.borrow()
        .get(&node_raw)
        .unwrap()
        .insert_text("XY");
    let doc = engine.views.get(&id).unwrap().document.clone().unwrap();
    let relaid = engine.build_layout_for_view(id, &doc, &[]);

    fn find_input_value(b: &LayoutBox) -> Option<String> {
        if let BoxType::FormControl(rustkit_layout::FormControlType::TextInput {
            value, ..
        }) = &b.box_type
        {
            return Some(value.clone());
        }
        b.children.iter().find_map(find_input_value)
    }
    assert_eq!(
        find_input_value(&relaid).as_deref(),
        Some("abXY"),
        "layout must read through live edit state, not the frozen DOM attribute"
    );
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn keys_go_nowhere_when_nothing_is_focused() {
    // The property that makes it safe to route window-level keys here:
    // with no focus and no listener cancelling the key, handle_text_key
    // must decline so the caller can fall back to scrolling.
    let (mut engine, id) =
        engine_with_html(r#"<html><body><input type="text"></body></html>"#);
    assert!(!engine.handle_text_key(id, 0, "c", false, false, false));
}
