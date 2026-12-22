use super::serialize::{is_html_element, noscript_is_raw, serialize_children, serialize_node};
use super::DomHost;
use rustkit_dom::{Document, Node, NodeId, NodeType};
use rustkit_js::JsValue;
use std::collections::HashMap;
use std::rc::Rc;

/// DOM-NODE-TABLE: what a wrapper's native handle owns: a pin on its node in the document (by
/// id, so it follows `replace_node_data`'s swap), released when the wrapper is collected.
pub(super) struct NodeHandle(pub(super) std::rc::Weak<Document>, pub(super) rustkit_dom::NodeId);

impl Drop for NodeHandle {
    fn drop(&mut self) {
        if let Some(document) = self.0.upgrade() {
            document.unpin(self.1);
        }
    }
}

pub(super) fn node_id(node: Option<Rc<Node>>) -> JsValue {
    node.map_or(JsValue::Null, |n| JsValue::Number(n.id.raw() as f64))
}

pub(super) fn id_list(nodes: impl IntoIterator<Item = Rc<Node>>) -> JsValue {
    let ids: Vec<String> = nodes.into_iter().map(|n| n.id.raw().to_string()).collect();
    JsValue::String(ids.join(" "))
}

/// A UTF-16 offset in a text node's data as the two character counts the
/// layout numbers a run by: the characters before it, and those characters
/// after white-space collapsing (each run of white space as one).
pub(super) fn text_offsets(data: &str, offset: usize) -> (usize, usize) {
    let (mut units, mut chars, mut collapsed, mut in_space) = (0, 0, 0, false);
    for c in data.chars() {
        if units >= offset {
            break;
        }
        units += c.len_utf16();
        chars += 1;
        let space = matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
        if !(space && in_space) {
            collapsed += 1;
        }
        in_space = space;
    }
    (chars, collapsed)
}

pub(super) fn number_arg(args: &[JsValue], index: usize) -> Option<f32> {
    match args.get(index) {
        Some(JsValue::Number(n)) if n.is_finite() => Some(*n as f32),
        _ => None,
    }
}

/// The deepest element whose published box contains the document point
/// `viewport + scroll`. A later node wins a tie.
pub(super) fn box_hit(host: &DomHost, x: f32, y: f32) -> Option<usize> {
    let document = host.document.as_ref()?;
    let px = x + host.scroll.0;
    let py = y + host.scroll.1;
    let mut best: Option<(usize, usize)> = None;
    for (&id, g) in &host.geometry {
        if g.width <= 0.0 || g.height <= 0.0 {
            continue;
        }
        if px < g.x || py < g.y || px >= g.x + g.width || py >= g.y + g.height {
            continue;
        }
        let mut depth = 0usize;
        let mut node = document.get_node(NodeId::new(id));
        while let Some(n) = node {
            depth += 1;
            node = n.parent();
        }
        let replace = match best {
            None => true,
            Some((d, _)) if depth > d => true,
            Some((d, prev)) if depth == d && id > prev => true,
            _ => false,
        };
        if replace {
            best = Some((depth, id));
        }
    }
    best.map(|(_, id)| id)
}

pub(super) fn string_arg(args: &[JsValue], index: usize) -> Option<&str> {
    match args.get(index) {
        Some(JsValue::String(s)) => Some(s),
        _ => None,
    }
}

/// `info(gen, id, field)`: one read of one node.
pub(super) fn node_info(
    node: &Rc<Node>,
    field: &str,
    templates: &HashMap<usize, Rc<Node>>,
    page: Option<&Rc<Document>>,
) -> JsValue {
    match field {
        "type" => JsValue::Number(match node.node_type {
            NodeType::Element { .. } => 1.0,
            NodeType::Text(_) => 3.0,
            NodeType::ProcessingInstruction { .. } => 7.0,
            NodeType::Comment(_) => 8.0,
            NodeType::Document => 9.0,
            NodeType::DocumentType { .. } => 10.0,
            NodeType::DocumentFragment => 11.0,
        }),
        "name" => JsValue::String(match &node.node_type {
            NodeType::Element { tag_name, .. } if is_html_element(node) => {
                tag_name.to_ascii_uppercase()
            }
            NodeType::Element { tag_name, .. } => tag_name.clone(),
            NodeType::Text(_) => "#text".to_string(),
            NodeType::Comment(_) => "#comment".to_string(),
            NodeType::Document => "#document".to_string(),
            NodeType::DocumentType { name, .. } => name.clone(),
            NodeType::ProcessingInstruction { target, .. } => target.clone(),
            NodeType::DocumentFragment => "#document-fragment".to_string(),
        }),
        "local" => match &node.node_type {
            NodeType::Element { tag_name, .. } => JsValue::String(tag_name.clone()),
            _ => JsValue::Null,
        },
        // DOM §4.4 textContent: null for documents and doctypes, the data
        // of character data, and the concatenated Text descendants of an
        // element (comments excluded).
        "text" => match &node.node_type {
            NodeType::Document | NodeType::DocumentType { .. } => JsValue::Null,
            NodeType::Text(data) | NodeType::Comment(data) => JsValue::String(data.clone()),
            NodeType::ProcessingInstruction { data, .. } => JsValue::String(data.clone()),
            NodeType::Element { .. } | NodeType::DocumentFragment => {
                JsValue::String(node.text_content())
            }
        },
        "parent" => node_id(node.parent()),
        // web_cssom.js: the lifetime of a <style>'s sheet (new children or
        // a move make a new one); a sheet's `disabled` belongs to one.
        "sheetGen" if page.is_some_and(|d| d.sheet_waits_for_parser(node.id) || d.link_sheet_needs_refresh(node)) => {
            JsValue::Null
        }
        "sheetGen" => JsValue::Number(node.sheet_generation() as f64),
        // web_net_bridge.js: the document's <meta name=referrer> policy, set when a valid one was
        // connected or changed and never reverted (META-REFERRER-STICKY); '' when none was set.
        "metaReferrer" => JsValue::String(node.meta_referrer_policy().unwrap_or("").to_string()),
        // web_forms.js: the generation of what can move a form control
        // (`rustkit_dom::form_generation`), for `form.elements`' cached walk.
        "formGen" => JsValue::Number(rustkit_dom::form_generation() as f64),
        // web_forms.js: whether any element in the node's tree has a `form` attribute
        // (a control naming its form by id), so `form.elements` walks the document only
        // then. A native walk: the page's selector matcher is not needed for it.
        "anyFormAttr" => {
            let mut root = node.clone();
            while let Some(parent) = root.parent() {
                root = parent;
            }
            let mut stack = vec![root];
            let mut any = false;
            while let Some(n) = stack.pop() {
                if n.get_attribute("form").is_some() {
                    any = true;
                    break;
                }
                stack.extend(n.children());
            }
            JsValue::Boolean(any)
        }
        // web_cssom.js: a `<link>`'s loaded sheet (LINK-STYLESHEET-CSSRULES):
        // its number, 0 for none, then its text, null when the sheet is
        // another origin's.
        "linkSheet" => JsValue::Number(page.and_then(|d| d.link_sheet(node)).map_or(0.0, |(serial, _)| serial as f64)),
        "linkSheetText" => match page.and_then(|d| d.link_sheet(node)) {
            Some((_, Some(text))) => JsValue::String(text.to_string()),
            _ => JsValue::Null,
        },
        "first" => node_id(node.first_child()),
        "last" => node_id(node.last_child()),
        "next" => node_id(node.next_sibling()),
        "prev" => node_id(node.previous_sibling()),
        "children" => id_list(node.children()),
        // Space-separated (a name never holds whitespace), in the element's
        // own order.
        "attrNames" => match &node.node_type {
            NodeType::Element { attributes, .. } => {
                let names: Vec<&str> = attributes.keys().map(String::as_str).collect();
                JsValue::String(names.join(" "))
            }
            _ => JsValue::Null,
        },
        "innerHTML" => {
            let mut out = String::new();
            serialize_children(node, &mut out, templates, noscript_is_raw(node, page));
            JsValue::String(out)
        }
        "outerHTML" => {
            let mut out = String::new();
            serialize_node(node, &mut out, templates, noscript_is_raw(node, page));
            JsValue::String(out)
        }
        "content" => node_id(templates.get(&node.id.raw()).cloned()),
        // The NodeId of the node's Document node, 0 for the page's (HTML2).
        "owner" => JsValue::Number(node.owner_document_id() as f64),
        _ => JsValue::Undefined,
    }
}
