//! NAV-FORMS-2 item 5 (R1 nit on #1820): `form_generation` changes only on what can change
//! a form's listed elements, so `form.elements` (web_forms.js) keeps its walk across the
//! DOM churn pages make while reading it in a loop: class, style, value and text writes.
//! Run by `cargo test -p rustkit-dom --lib form_generation`.

use super::*;

fn element(tag: &str, pairs: &[(&str, &str)]) -> NodeType {
    NodeType::Element {
        tag_name: tag.to_string(),
        namespace: String::from("http://www.w3.org/1999/xhtml"),
        attributes: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    }
}

fn page() -> Document {
    Document::parse_html(
        "<html><body><form id=f><input id=i name=q><div id=d class=x>t</div></form><p id=p>u</p></body></html>",
    )
    .unwrap()
}

#[test]
fn form_generation_ignores_changes_that_cannot_move_a_control() {
    let doc = page();
    let g = form_generation();
    let div = doc.get_element_by_id("d").unwrap();
    doc.replace_node_data(div.id, element("div", &[("id", "d"), ("class", "y"), ("style", "color:red")]));
    let input = doc.get_element_by_id("i").unwrap();
    doc.replace_node_data(input.id, element("input", &[("id", "i"), ("name", "q"), ("value", "typed")]));
    let text = doc.get_element_by_id("d").unwrap().first_child().unwrap();
    doc.replace_node_data(text.id, NodeType::Text("v".into()));
    let p = doc.get_element_by_id("p").unwrap();
    let more = doc.create_node(NodeType::Text("w".into()));
    p.append_child(more.clone());
    more.remove_from_parent();
    let note = doc.create_node(NodeType::Comment("c".into()));
    p.insert_before(note, p.first_child().unwrap());
    assert_eq!(form_generation(), g, "class/style/value/text writes and text or comment inserts");
}

/// Asserts `step` moved `form_generation`.
fn bumps(what: &str, step: impl FnOnce()) {
    let g = form_generation();
    step();
    assert_ne!(form_generation(), g, "{what}");
}

#[test]
fn form_generation_changes_when_a_control_can_move() {
    let doc = page();
    let p = doc.get_element_by_id("p").unwrap();
    let select = doc.create_node(element("select", &[]));
    bumps("an inserted control", || p.append_child(select.clone()));
    bumps("a removed control", || select.remove_from_parent());
    let i = doc.get_element_by_id("i").unwrap().id;
    bumps("a form attribute", || {
        doc.replace_node_data(i, element("input", &[("id", "i"), ("name", "q"), ("form", "f")]));
    });
    bumps("an input's type", || {
        doc.replace_node_data(i, element("input", &[("id", "i"), ("name", "q"), ("form", "f"), ("type", "image")]));
    });
    let f = doc.get_element_by_id("f").unwrap().id;
    bumps("a form's id", || {
        doc.replace_node_data(f, element("form", &[("id", "g")]));
    });
}
