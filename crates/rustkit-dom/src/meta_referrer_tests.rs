//! META-REFERRER-STICKY: a document's `<meta name=referrer>` policy is set when a valid one is connected or a connected
//! one changes (HTML "update the referrer policy" steps), is never reverted when the meta goes, and the last one set
//! in time wins, wherever it sits in the tree. Every case is one Chrome 148 measured
//! (docs/diagnostics/2026-12-17/meta-referrer-sticky/chrome-148-meta-referrer-sticky.json: what a fetch and an image
//! sent after the script). Run by `cargo test -p rustkit-dom --lib` (the Mac gate's crate suites).

use super::*;

fn attrs(pairs: &[(&str, &str)]) -> AttrMap {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn element(tag: &str, pairs: &[(&str, &str)]) -> NodeType {
    NodeType::Element {
        tag_name: tag.to_string(),
        namespace: String::from("http://www.w3.org/1999/xhtml"),
        attributes: attrs(pairs),
    }
}

fn meta(doc: &Document, content: &str) -> Rc<Node> {
    doc.create_node(element("meta", &[("name", "referrer"), ("content", content)]))
}

fn page(head: &str) -> Document {
    Document::parse_html(&format!("<html><head>{head}</head><body><p>x</p></body></html>")).unwrap()
}

fn policy(doc: &Document) -> Option<&'static str> {
    doc.meta_referrer_policy()
}

#[test]
fn parsed_metas_set_it_in_order_and_none_leaves_it_unset() {
    assert_eq!(policy(&page("")), None);
    assert_eq!(policy(&page(r#"<meta name="referrer" content="unsafe-url">"#)), Some("unsafe-url"));
    let two = page(r#"<meta name="referrer" content="unsafe-url"><meta name="referrer" content="no-referrer">"#);
    assert_eq!(policy(&two), Some("no-referrer"));
    // Names and values match without case or surrounding space; an invalid value is no policy.
    assert_eq!(policy(&page(r#"<meta name="Referrer" content=" Same-Origin "><meta name="referrer" content="bogus">"#)),
               Some("same-origin"));
}

#[test]
fn removing_a_meta_never_reverts_the_policy() {
    let doc = page(r#"<meta id="m0" name="referrer" content="unsafe-url">"#);
    doc.get_element_by_id("m0").unwrap().remove_from_parent();
    assert_eq!(policy(&doc), Some("unsafe-url"));
    // Two parsed: removing either leaves the last one set (no-referrer).
    for gone in ["m0", "m1"] {
        let doc = page(r#"<meta id="m0" name="referrer" content="unsafe-url"><meta id="m1" name="referrer" content="no-referrer">"#);
        doc.get_element_by_id(gone).unwrap().remove_from_parent();
        assert_eq!(policy(&doc), Some("no-referrer"), "{gone} removed");
    }
}

#[test]
fn an_inserted_meta_sets_it_and_keeps_it_when_removed_again() {
    let doc = page("");
    let m = meta(&doc, "unsafe-url");
    doc.head().unwrap().append_child(m.clone());
    assert_eq!(policy(&doc), Some("unsafe-url"));
    m.remove_from_parent();
    assert_eq!(policy(&doc), Some("unsafe-url"));
    let doc = page(r#"<meta name="referrer" content="unsafe-url">"#);
    let m = meta(&doc, "no-referrer");
    doc.head().unwrap().append_child(m.clone());
    m.remove_from_parent();
    assert_eq!(policy(&doc), Some("no-referrer"));
}

#[test]
fn the_last_set_in_time_wins_not_the_last_in_the_tree() {
    let doc = page(r#"<meta name="referrer" content="no-referrer">"#);
    let head = doc.head().unwrap();
    head.insert_before(meta(&doc, "unsafe-url"), head.first_child().unwrap());
    assert_eq!(policy(&doc), Some("unsafe-url"));
}

#[test]
fn changing_a_connected_meta_sets_it_and_an_invalid_change_keeps_it() {
    let doc = page(r#"<meta id="m0" name="referrer" content="no-referrer">"#);
    let id = doc.get_element_by_id("m0").unwrap().id;
    doc.replace_node_data(id, element("meta", &[("id", "m0"), ("name", "referrer"), ("content", "unsafe-url")]));
    assert_eq!(policy(&doc), Some("unsafe-url"));
    let doc = page(r#"<meta id="m0" name="referrer" content="unsafe-url">"#);
    let id = doc.get_element_by_id("m0").unwrap().id;
    doc.replace_node_data(id, element("meta", &[("id", "m0"), ("name", "referrer"), ("content", "bogus")]));
    assert_eq!(policy(&doc), Some("unsafe-url"));
}

#[test]
fn an_invalid_or_empty_inserted_meta_keeps_it() {
    for content in ["bogus", ""] {
        let doc = page(r#"<meta name="referrer" content="unsafe-url">"#);
        doc.head().unwrap().append_child(meta(&doc, content));
        assert_eq!(policy(&doc), Some("unsafe-url"), "content {content:?}");
    }
}

#[test]
fn a_name_set_later_on_a_connected_meta_sets_it() {
    let doc = page(r#"<meta name="referrer" content="no-referrer">"#);
    let m = doc.create_node(element("meta", &[("content", "unsafe-url")]));
    doc.head().unwrap().append_child(m.clone());
    assert_eq!(policy(&doc), Some("no-referrer"));
    doc.replace_node_data(m.id, element("meta", &[("content", "unsafe-url"), ("name", "referrer")]));
    assert_eq!(policy(&doc), Some("unsafe-url"));
}

#[test]
fn a_meta_never_connected_does_nothing() {
    let doc = page(r#"<meta name="referrer" content="no-referrer">"#);
    let m = meta(&doc, "unsafe-url");
    let div = doc.create_node(element("div", &[]));
    div.append_child(m.clone());
    doc.replace_node_data(m.id, element("meta", &[("name", "referrer"), ("content", "origin")]));
    assert_eq!(policy(&doc), Some("no-referrer"));
}

#[test]
fn a_meta_inserted_inside_a_subtree_or_in_the_body_sets_it() {
    // innerHTML and a fragment insert a subtree built detached; a meta in the body counts too.
    let doc = page(r#"<meta name="referrer" content="no-referrer">"#);
    let wrap = doc.create_node(element("div", &[]));
    wrap.append_child(meta(&doc, "unsafe-url"));
    doc.body().unwrap().append_child(wrap);
    assert_eq!(policy(&doc), Some("unsafe-url"));
    let doc = page(r#"<meta name="referrer" content="no-referrer">"#);
    for node in doc.parse_fragment(r#"<meta name="referrer" content="unsafe-url">"#, "body").unwrap() {
        doc.body().unwrap().append_child(node);
    }
    assert_eq!(policy(&doc), Some("unsafe-url"));
}
