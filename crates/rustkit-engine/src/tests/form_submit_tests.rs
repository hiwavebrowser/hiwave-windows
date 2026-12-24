use super::*;

// ---- Enter in a form field submits it ----
//
// Typing is only useful if something happens on Enter. All fixtures are
// built from real HTML through the production layout/DOM path, per the
// node_id lesson: hand-built structures pass while the real path is
// broken.

#[cfg(all(target_os = "macos", feature = "headless"))]
fn engine_with(html: &str, url: &str) -> (Engine, EngineViewId, std::rc::Rc<Document>) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 800, 600))
        .expect("view");
    let doc = std::rc::Rc::new(Document::parse_html(html).expect("parse"));
    let view = engine.views.get_mut(&id).expect("view");
    view.document = Some(doc.clone());
    view.url = Some(Url::parse(url).unwrap());
    (engine, id, doc)
}

#[cfg(all(target_os = "macos", feature = "headless"))]
fn find_by_tag(n: &std::rc::Rc<Node>, tag: &str) -> Option<std::rc::Rc<Node>> {
    if let NodeType::Element { tag_name, .. } = &n.node_type {
        if tag_name.eq_ignore_ascii_case(tag) {
            return Some(n.clone());
        }
    }
    n.children().iter().find_map(|c| find_by_tag(c, tag))
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn submitting_carries_what_the_user_typed_not_the_authored_value() {
    let (mut engine, id, doc) = engine_with(
        r#"<html><body><form action="/search"><input name="q" value="old"></form></body></html>"#,
        "https://example.com/page",
    );
    let input = find_by_tag(&doc.root(), "input").expect("input");
    engine.views.get_mut(&id).unwrap().lay.focused_node.set(Some(input.id));
    engine.views.get_mut(&id).unwrap().lay.edit_states.borrow_mut().insert(
        input.id.raw(),
        rustkit_dom::forms::TextEditState::with_value("typed"),
    );

    let sub = engine.form_submission_for_focus(id).expect("submission");
    assert!(
        sub.url.contains("q=typed"),
        "submission must carry live edit state, got {}",
        sub.url
    );
    assert!(!sub.url.contains("old"), "authored value must not win");
    assert!(sub.url.starts_with("https://example.com/search"),
        "action must resolve against the document URL, got {}", sub.url);
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn unnamed_disabled_and_unchecked_controls_do_not_submit() {
    // HTML §4.10 successful-controls rules. Each of these silently
    // corrupts a query string if it leaks in.
    let (mut engine, id, doc) = engine_with(
        r#"<html><body><form action="/s">
             <input name="kept" value="1">
             <input value="no-name">
             <input name="off" value="2" disabled>
             <input type="checkbox" name="box" value="3">
             <input type="submit" name="btn" value="Go">
           </form></body></html>"#,
        "https://example.com/",
    );
    let input = find_by_tag(&doc.root(), "input").expect("input");
    engine.views.get_mut(&id).unwrap().lay.focused_node.set(Some(input.id));

    let sub = engine.form_submission_for_focus(id).expect("submission");
    assert!(sub.url.contains("kept=1"));
    for forbidden in ["no-name", "off=", "box=", "btn="] {
        assert!(
            !sub.url.contains(forbidden),
            "{forbidden} must not be submitted; got {}",
            sub.url
        );
    }
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_post_form_submits_a_post_with_its_body() {
    // Quietly turning a POST into a GET would send form data in a URL, so a POST form
    // submits a POST: its body, and the Content-Type of its enctype (POST-NAVIGATION).
    let (mut engine, id, doc) = engine_with(
        r#"<html><body><form action="/s" method="post"><input name="q" value="x"></form></body></html>"#,
        "https://example.com/",
    );
    let input = find_by_tag(&doc.root(), "input").expect("input");
    engine.views.get_mut(&id).unwrap().lay.focused_node.set(Some(input.id));
    let sub = engine.form_submission_for_focus(id).expect("a POST form submits");
    assert!(sub.is_post());
    assert_eq!(sub.url, "https://example.com/s");
    assert_eq!(sub.body.as_deref(), Some(&b"q=x"[..]));
    assert_eq!(sub.content_type.as_deref(), Some("application/x-www-form-urlencoded"));
}

#[test]
#[cfg(all(target_os = "macos", feature = "headless"))]
fn a_field_outside_any_form_submits_nothing() {
    let (mut engine, id, doc) = engine_with(
        r#"<html><body><input name="loose" value="x"></body></html>"#,
        "https://example.com/",
    );
    let input = find_by_tag(&doc.root(), "input").expect("input");
    engine.views.get_mut(&id).unwrap().lay.focused_node.set(Some(input.id));
    assert!(engine.form_submission_for_focus(id).is_none());
}
