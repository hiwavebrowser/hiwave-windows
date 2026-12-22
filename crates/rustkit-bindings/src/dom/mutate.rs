use super::dirty_reach::{node_label, trace_dirty, write_kind, write_reach};
use super::host::{DomHost, SharedDomHost};
use super::node_info::{node_id, number_arg, string_arg};
use super::serialize::{is_html_element, is_in_html_content};
use crate::{inner_text, DomDirty, Gap, MutationKind, MutationLog, MutationRecord, ScriptMutations};
use rustkit_dom::{Document, Node, NodeId, NodeType};
use rustkit_js::JsValue;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// DOM §4.2.2.1 "host-including inclusive ancestor": is `ancestor` `node`
/// or one of its ancestors, climbing from a shadow root to its host, so a
/// host cannot be inserted into its own shadow tree?
fn is_host_including_inclusive_ancestor(ancestor: &Rc<Node>, node: &Rc<Node>) -> bool {
    // A new leaf cannot contain the destination. A childless host
    // can still contain it through its shadow root.
    if ancestor.first_child().is_none() && ancestor.shadow_root().is_none() {
        return ancestor.id == node.id;
    }
    let mut current = Some(node.clone());
    while let Some(n) = current {
        if n.id == ancestor.id {
            return true;
        }
        current = n.parent().or_else(|| n.shadow_host());
    }
    false
}

fn is_child_of(node: &Rc<Node>, parent: &Rc<Node>) -> bool {
    node.parent().is_some_and(|p| p.id == parent.id)
}

/// DOM §4.2.3 "pre-insert" `node` into `parent` before `child` (`None`
/// appends). Returns the DOMException name on a failed validity check,
/// before anything is touched. `replacing`: the caller takes `child` out
/// next (replaceChild, replaceWith), so a Document is checked by the
/// "replace" rules, which do not count `child` itself.
fn pre_insert(
    parent: &Rc<Node>,
    node: &Rc<Node>,
    child: Option<Rc<Node>>,
    replacing: bool,
) -> Result<(), &'static str> {
    let document = matches!(parent.node_type, NodeType::Document);
    if !document && !parent.is_element() && !is_fragment(parent) {
        return Err("HierarchyRequestError");
    }
    if is_host_including_inclusive_ancestor(node, parent) || node.is_shadow_root() {
        return Err("HierarchyRequestError");
    }
    if child.as_ref().is_some_and(|c| !is_child_of(c, parent)) {
        return Err("NotFoundError");
    }
    match node.node_type {
        NodeType::Document => return Err("HierarchyRequestError"),
        NodeType::DocumentType { .. } if !document => return Err("HierarchyRequestError"),
        NodeType::Text(_) if document => return Err("HierarchyRequestError"),
        _ => {}
    }
    if document {
        document_child_check(parent, node, child.as_ref(), replacing)?;
    }
    // Inserting a node before itself inserts it before its next sibling.
    let child = match child {
        Some(c) if c.id == node.id => node.next_sibling(),
        other => other,
    };
    // Inserting a fragment inserts its children, in order, and empties it.
    let insert = |node: Rc<Node>| {
        node.remove_from_parent();
        match &child {
            Some(c) => parent.insert_before(node, c.clone()),
            None => parent.append_child(node),
        }
    };
    if is_fragment(node) {
        node.children().into_iter().for_each(insert);
    } else {
        insert(node.clone());
    }
    Ok(())
}

/// DOM §4.2.3 step 6 of "ensure pre-insert validity" (and step 6 of
/// "replace"): a Document has at most one element child and one doctype,
/// the doctype before the element.
fn document_child_check(
    document: &Rc<Node>,
    node: &Rc<Node>,
    child: Option<&Rc<Node>>,
    replacing: bool,
) -> Result<(), &'static str> {
    let is_doctype = |n: &Rc<Node>| matches!(n.node_type, NodeType::DocumentType { .. });
    let kids = document.children();
    // When replacing, `child` is about to leave and does not count.
    let counted = |n: &&Rc<Node>| !(replacing && child.is_some_and(|c| c.id == n.id));
    let has_element = kids.iter().filter(counted).any(|n| n.is_element());
    let has_doctype = kids.iter().filter(counted).any(is_doctype);
    let at = child.and_then(|c| kids.iter().position(|k| k.id == c.id));
    let doctype_after = at.is_some_and(|i| kids[i + 1..].iter().any(is_doctype));
    let element_before = at.is_some_and(|i| kids[..i].iter().any(|n| n.is_element()));
    let before_doctype = !replacing && child.is_some_and(is_doctype);
    let one_element = |elements: usize| {
        elements == 1 && (has_element || before_doctype || doctype_after)
    };
    let bad = match node.node_type {
        NodeType::DocumentFragment => {
            let inner = node.children();
            let elements = inner.iter().filter(|n| n.is_element()).count();
            elements > 1
                || inner.iter().any(|n| matches!(n.node_type, NodeType::Text(_)))
                || one_element(elements)
        }
        NodeType::Element { .. } => one_element(1),
        NodeType::DocumentType { .. } => {
            has_doctype || element_before || (child.is_none() && has_element)
        }
        _ => false,
    };
    match bad {
        true => Err("HierarchyRequestError"),
        false => Ok(()),
    }
}

fn is_fragment(node: &Node) -> bool {
    matches!(node.node_type, NodeType::DocumentFragment)
}

pub(super) fn is_template(node: &Node) -> bool {
    is_html_element(node) && node.tag_name() == Some("template")
}

/// HTML §4.12.3: a parsed `<template>`'s children belong to its content,
/// a DocumentFragment outside the tree, not to the element. Gives every
/// template in `root`'s subtree (`root` included, and templates nested in
/// the moved content) a content fragment and moves its children there.
/// Run on freshly parsed nodes only: children script appends to a
/// template later stay real children, as in the spec.
/// Where the table of template contents keeps the inert document that
/// owns them all (HTML §4.12.3 "template contents owner document"). No
/// node has NodeId 0.
const TEMPLATE_OWNER: usize = 0;

/// The document that owns every template's contents, made on first use.
pub(super) fn template_owner(document: &Document, templates: &mut HashMap<usize, Rc<Node>>) -> usize {
    templates
        .entry(TEMPLATE_OWNER)
        .or_insert_with(|| {
            let doc = document.create_node(NodeType::Document);
            doc.set_owner(doc.id.raw());
            doc
        })
        .id
        .raw()
}

pub(super) fn adopt_template_contents(
    document: &Document,
    root: &Rc<Node>,
    templates: &mut HashMap<usize, Rc<Node>>,
) {
    let owner = template_owner(document, templates);
    let mut pending = vec![root.clone()];
    while let Some(node) = pending.pop() {
        if is_template(&node) {
            let content = templates
                .entry(node.id.raw())
                .or_insert_with(|| {
                    // A template's contents are in the inert document that
                    // holds every template's contents (its owner document).
                    let fragment = document.create_node(NodeType::DocumentFragment);
                    fragment.set_owner(owner);
                    fragment
                })
                .clone();
            for child in node.children() {
                child.remove_from_parent();
                content.append_child(child);
            }
            pending.push(content);
        }
        pending.extend(node.shadow_root());
        pending.extend(node.children());
    }
}

/// Whether this insertion can skip the frame hook. The common element
/// arrives empty or carrying just its text. Fragments need the hook even
/// after they have emptied into their destination.
pub(super) fn mutate(host: &DomHost, args: &[JsValue]) -> Result<bool, &'static str> {
    let (Some(parent), Some(node)) = (host.node_at(args, 2), host.node_at(args, 3)) else {
        return Err("NotFoundError");
    };
    match string_arg(args, 1) {
        Some("insert") => {
            let child = match args.get(4) {
                None | Some(JsValue::Null) | Some(JsValue::Undefined) => None,
                Some(_) => Some(host.node_at(args, 4).ok_or("NotFoundError")?),
            };
            let replacing = matches!(args.get(5), Some(JsValue::Boolean(true)));
            pre_insert(&parent, &node, child, replacing)?;
            Ok(node.tag_name().is_some_and(|tag| !tag.eq_ignore_ascii_case("iframe"))
                && node.first_child().is_none_or(|c| c.is_text() && c.next_sibling().is_none()))
        }
        Some("remove") if is_child_of(&node, &parent) => {
            node.remove_from_parent();
            Ok(false)
        }
        Some("remove") => Err("NotFoundError"),
        _ => Err("NotSupportedError"),
    }
}

/// Is `name` usable as an element or attribute name? A simplified XML
/// `Name` check: non-empty, and none of the characters that end a name in
/// the HTML tokenizer. Failing it is DOM's InvalidCharacterError.
pub(super) fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.chars().any(|c| {
            c.is_ascii_whitespace() || matches!(c, '\0' | '/' | '>' | '=' | '"' | '\'' | '<')
        })
}

/// `write(gen, op, id, a, b)`: one write to a node's own data, or a node
/// creation. `Ok` carries what to return to script (a new node's id, or
/// null) and the §3 bucket the write dirtied.
pub(super) fn write(host: &DomHost, args: &[JsValue]) -> Result<(JsValue, DomDirty), &'static str> {
    let document = args
        .first()
        .and_then(|g| host.document_for(g))
        .ok_or("NotFoundError")?;
    let op = string_arg(args, 1).ok_or("NotSupportedError")?;
    if let Some(kind) = op.strip_prefix("create:") {
        let data = string_arg(args, 2).unwrap_or("").to_string();
        // DOMParser (HTML §8.5.1): parse `data` as a whole HTML document,
        // then copy it under a detached Document node here. Its nodes share
        // this Document's node table (so wrappers and tree moves work on
        // them) but are in no rendered tree.
        // Range.createContextualFragment: the fragment parsing algorithm
        // with `data` as the context element's tag and the HTML in the
        // next argument. The fragment is detached. Script marks its
        // `<script>` elements so they run when the fragment is inserted.
        if kind == "fragmentHTML" {
            let context = if data.is_empty() { "body" } else { data.as_str() };
            let html = string_arg(args, 3).unwrap_or("");
            // The fragment is the range's document's (`args[4]`, its
            // Document node) and is parsed with that document's scripting
            // flag: on only for the page's own document when it runs
            // script; off for any other, or when the document is unknown.
            let owner = number_arg(args, 4)
                .filter(|n| *n >= 0.0)
                .and_then(|n| document.get_node(NodeId::new(n as usize)))
                .filter(|n| matches!(n.node_type, NodeType::Document))
                .map_or(0, |n| n.owner_document_id());
            let scripting = document.scripting() && owner == document.root().id.raw();
            let nodes = document
                .parse_fragment_scripted(html, context, true, false, scripting)
                .map_err(|_| "SyntaxError")?;
            let fragment = document.create_node(NodeType::DocumentFragment);
            fragment.set_owner(owner);
            let templates = &mut host.templates.borrow_mut();
            for child in nodes {
                adopt_template_contents(document, &child, templates);
                fragment.append_child(child);
            }
            return Ok((node_id(Some(fragment)), DomDirty::Clean));
        }
        if kind == "document" {
            let parsed = Document::parse_html(&data).map_err(|_| "SyntaxError")?;
            let doc = document.create_node(NodeType::Document);
            // Scripting is off in it: what is put in it is its.
            doc.set_owner(doc.id.raw());
            let templates = &mut host.templates.borrow_mut();
            for child in parsed.root().children() {
                // The parsed tree's NodeIds are its own: clone with an
                // empty template table, then give its templates content.
                doc.append_child(clone_node(document, &child, true, &mut HashMap::new()));
            }
            // An HTML document always has a body, but rustkit-html drops
            // it (and the text) for text-only input; supply an empty one.
            // A frameset document's body element is its frameset (§3.1.3).
            if let Some(html) = doc
                .children()
                .into_iter()
                .find(|n| n.tag_name() == Some("html"))
            {
                if !html.children().iter().any(|n| matches!(n.tag_name(), Some("body") | Some("frameset"))) {
                    html.append_child(document.create_node(NodeType::Element {
                        tag_name: String::from("body"),
                        namespace: String::from("http://www.w3.org/1999/xhtml"),
                        attributes: Default::default(),
                    }));
                }
            }
            adopt_template_contents(document, &doc, templates);
            return Ok((node_id(Some(doc)), DomDirty::Clean));
        }
        let node_type = match kind {
            "element" if is_valid_name(&data) => NodeType::Element {
                // An HTML document lowercases the name it is given.
                tag_name: data.to_ascii_lowercase(),
                namespace: String::from("http://www.w3.org/1999/xhtml"),
                attributes: Default::default(),
            },
            "element" => return Err("InvalidCharacterError"),
            "text" => NodeType::Text(data),
            "comment" => NodeType::Comment(data),
            "fragment" => NodeType::DocumentFragment,
            _ => return Err("NotSupportedError"),
        };
        // A detached node is in no tree, so nothing needs a restyle yet.
        let node = document.create_node(node_type);
        if let Some(owner_id) = number_arg(args, 3).filter(|n| *n >= 0.0) {
            if let Some(owner) = document.get_node(NodeId::new(owner_id as usize)) {
                if matches!(owner.node_type, NodeType::Document) {
                    node.set_owner(owner.owner_document_id());
                }
            }
        }
        adopt_template_contents(document, &node, &mut host.templates.borrow_mut());
        return Ok((node_id(Some(node)), DomDirty::Clean));
    }
    let node = host.node_at(args, 2).ok_or("NotFoundError")?;
    match (op, &node.node_type) {
        (
            "setAttr" | "removeAttr",
            NodeType::Element {
                tag_name,
                namespace,
                attributes,
            },
        ) => {
            let name = string_arg(args, 3).ok_or("InvalidCharacterError")?;
            if !is_valid_name(name) {
                return Err("InvalidCharacterError");
            }
            let name = if is_html_element(&node) {
                name.to_ascii_lowercase()
            } else {
                name.to_string()
            };
            // An `<img>` in a template's contents is in an inert document:
            // Chrome does not fetch it, so the engine is not told of it.
            if op == "setAttr" && tag_name == "img" && matches!(name.as_str(), "src" | "srcset") {
                let mut top = node.clone();
                while let Some(parent) = top.parent() {
                    top = parent;
                }
                let in_template = host.templates.borrow().values().any(|content| Rc::ptr_eq(content, &top));
                if !in_template {
                    host.image_writes.borrow_mut().insert(node.id.raw());
                    host.image_loading.borrow_mut().insert(node.id.raw());
                }
            }
            let mut attributes = attributes.clone();
            let changed = if op == "setAttr" {
                let value = string_arg(args, 4).unwrap_or("").to_string();
                attributes.insert(name, value.clone()) != Some(value)
            } else {
                attributes.remove(&name).is_some()
            };
            if !changed {
                return Ok((JsValue::Null, DomDirty::Clean));
            }
            document.replace_node_data(
                node.id,
                NodeType::Element {
                    tag_name: tag_name.clone(),
                    namespace: namespace.clone(),
                    attributes,
                },
            );
            // Pin §3.3 restyles `style`/`class`/`id`; any other attribute
            // restyles too, since attribute selectors can match on it.
            Ok((JsValue::Null, DomDirty::Style))
        }
        ("setText", NodeType::Text(old) | NodeType::Comment(old)) => {
            let data = string_arg(args, 3).unwrap_or("").to_string();
            // LAT7: the same data again changes nothing.
            if *old == data {
                return Ok((JsValue::Null, DomDirty::Clean));
            }
            let (node_type, bucket) = match node.node_type {
                // Pin §3.3: a text change relayouts.
                NodeType::Text(_) => (NodeType::Text(data), DomDirty::Layout),
                // A comment is never styled or laid out.
                _ => (NodeType::Comment(data), DomDirty::Clean),
            };
            document.replace_node_data(node.id, node_type);
            Ok((JsValue::Null, bucket))
        }
        // DOM §4.4 textContent setter on an element or fragment: replace
        // all children with one Text node (none for the empty string).
        ("setText", NodeType::Element { .. } | NodeType::DocumentFragment) => {
            let removed: usize = node.children().iter().map(|child| child.subtree_len()).sum();
            let tag = node.tag_name().unwrap_or("-").to_string();
            let id = node.get_attribute("id").unwrap_or("").to_string();
            rustkit_dom::note_large_clear(&tag, &id, removed);
            for child in node.children() {
                child.remove_from_parent();
            }
            let data = string_arg(args, 3).unwrap_or("");
            if !data.is_empty() {
                node.append_child(document.create_node(NodeType::Text(data.to_string())));
            }
            Ok((JsValue::Null, DomDirty::Style))
        }
        // Documents and doctypes ignore textContent writes.
        ("setText", _) => Ok((JsValue::Null, DomDirty::Clean)),
        // Cloning a document needs a second Document; not yet.
        ("clone", NodeType::Document) => Err("NotSupportedError"),
        // The clone is detached, so nothing needs a restyle yet.
        ("clone", _) => {
            let deep = matches!(args.get(3), Some(JsValue::Boolean(true)));
            let templates = &mut host.templates.borrow_mut();
            let copy = clone_node(document, &node, deep, templates);
            Ok((node_id(Some(copy)), DomDirty::Clean))
        }
        // `adoptTo(doc)`: the node (just made by, adopted by or imported
        // into the document `doc`) takes that document's scripting state.
        ("adoptTo", _) => {
            let owner = number_arg(args, 3)
                .filter(|n| *n >= 0.0)
                .and_then(|n| document.get_node(NodeId::new(n as usize)))
                .ok_or("NotFoundError")?;
            if !matches!(owner.node_type, NodeType::Document) {
                return Err("NotSupportedError");
            }
            // Every Document node owns itself, the page's included.
            node.set_owner(owner.owner_document_id());
            Ok((JsValue::Null, DomDirty::Clean))
        }
        // HTML §8.5 innerHTML setter: parse as the element's contents (the
        // fragment parsing algorithm), then replace all children with it.
        // A template's innerHTML is its content's (HTML §4.12.3).
        ("setHTML", NodeType::Element { tag_name, .. }) => {
            let html = string_arg(args, 3).unwrap_or("");
            // The fragment's scripting flag is its context element's
            // document's (HTML §13.4): off in a template's contents and in
            // a document `DOMParser` or `createHTMLDocument` made, whose
            // nodes live in this Document under a Document node of their
            // own, so `<noscript>` content there is elements.
            let mut top = node.clone();
            while let Some(parent) = top.parent() {
                top = parent;
            }
            let inert = tag_name.eq_ignore_ascii_case("template")
                || node.owner_document_id() != document.root().id.raw()
                || (matches!(top.node_type, NodeType::Document) && !Rc::ptr_eq(&top, document.root()));
            let nodes = document
                .parse_fragment_scripted(
                    html,
                    tag_name,
                    is_in_html_content(&node),
                    node.holds_svg_content(),
                    document.scripting() && !inert,
                )
                .map_err(|_| "SyntaxError")?;
            let templates = &mut host.templates.borrow_mut();
            let target = templates
                .get(&node.id.raw())
                .cloned()
                .unwrap_or(node.clone());
            let removed: usize = target.children().iter().map(|child| child.subtree_len()).sum();
            let tag = target.tag_name().unwrap_or("-").to_string();
            let id = target.get_attribute("id").unwrap_or("").to_string();
            rustkit_dom::note_large_clear(&tag, &id, removed);
            for child in target.children() {
                child.remove_from_parent();
            }
            for child in nodes {
                adopt_template_contents(document, &child, templates);
                target.append_child(child);
            }
            Ok((JsValue::Null, DomDirty::Style))
        }
        ("setInnerText", NodeType::Element { .. }) => {
            inner_text::set_inner_text(document, &node, string_arg(args, 3).unwrap_or(""));
            Ok((JsValue::Null, DomDirty::Style))
        }
        _ => Err("NotSupportedError"),
    }
}

/// The per-node record a `write` op makes (the `MutationLog`), read before
/// the write so `class` and `id` keep their old value. `None` for an op
/// that writes no connected data (creation, clone) or an unknown node.
fn holds_sheet_owner(node: &Rc<Node>) -> bool {
    matches!(node.tag_name().map(str::to_ascii_lowercase).as_deref(), Some("style" | "link"))
        || node.children().iter().any(holds_sheet_owner)
}

pub(super) fn write_record(host: &DomHost, args: &[JsValue]) -> Option<MutationRecord> {
    let node = host.node_at(args, 2)?;
    let record = |kind, attr: Option<String>, old: Option<String>| MutationRecord {
        node: node.id.raw(),
        kind,
        attr,
        old,
        child: None,
        gap: None,
    };
    match (string_arg(args, 1)?, &node.node_type) {
        ("setAttr" | "removeAttr", NodeType::Element { .. }) => {
            let name = string_arg(args, 3)?;
            // Every attribute write passes here: a wheel handler attribute
            // can hear and cancel the wheel (`note_wheel_handler_attribute`).
            if string_arg(args, 1) == Some("setAttr") {
                host.note_wheel_handler_attribute(name);
            }
            let name = if is_html_element(&node) {
                name.to_ascii_lowercase()
            } else {
                name.to_string()
            };
            let old = matches!(name.as_str(), "class" | "id" | "style")
                .then(|| node.get_attribute(&name).map(str::to_string))
                .flatten();
            let kind = match name.as_str() {
                "style" => MutationKind::Style,
                _ => MutationKind::Attribute,
            };
            Some(record(kind, Some(name), old))
        }
        ("setText", NodeType::Text(_) | NodeType::Comment(_)) => Some(record(MutationKind::Text, None, None)),
        // The element's children are replaced.
        // A write that replaces every child says in `old` when it takes a `<style>` or `<link>` away: the
        // old children are gone by flush time, and a sheet leaving body restyles the whole page.
        ("setText" | "setHTML" | "setInnerText", _) => {
            let held_sheet = node.children().iter().any(holds_sheet_owner);
            Some(record(MutationKind::ChildList, None, held_sheet.then(|| "sheet".to_string())))
        }
        _ => None,
    }
}

/// The per-node records a `mutate` op makes: the parent with the node it
/// gained or lost. A move also records the parent it left; a fragment
/// inserts its children, not itself.
pub(super) fn mutate_records(host: &DomHost, args: &[JsValue]) -> Vec<MutationRecord> {
    let (Some(parent), Some(node)) = (host.node_at(args, 2), host.node_at(args, 3)) else {
        return Vec::new();
    };
    let record = |parent: usize, child: usize, gap: Option<Gap>| MutationRecord {
        node: parent,
        kind: MutationKind::ChildList,
        attr: None,
        old: None,
        child: Some(child),
        gap,
    };
    // Where `node` sits now, as the place it leaves: the element before it.
    let gap = || {
        let mut at = node.previous_sibling();
        while let Some(prev) = at.clone().filter(|p| !p.is_element()) {
            at = prev.previous_sibling();
        }
        Some(Gap { after: at.map(|p| p.id.raw()) })
    };
    match string_arg(args, 1) {
        Some("insert") if matches!(node.node_type, NodeType::DocumentFragment) => node
            .children()
            .iter()
            .map(|c| record(parent.id.raw(), c.id.raw(), None))
            .collect(),
        Some("insert") => node
            .parent()
            .map(|old| record(old.id.raw(), node.id.raw(), gap()))
            .into_iter()
            .chain([record(parent.id.raw(), node.id.raw(), None)])
            .collect(),
        Some("remove") => vec![record(parent.id.raw(), node.id.raw(), gap())],
        _ => Vec::new(),
    }
}


pub(super) fn dom_write(
    h: &SharedDomHost,
    d: &crate::DirtyMark,
    m: &RefCell<ScriptMutations>,
    l: &RefCell<MutationLog>,
    args: &[JsValue],
) -> JsValue {
    let host = h.borrow();
    let record = write_record(&host, args);
    let (reach, cause) = write_reach(&host, args, d);
    match write(&host, args) {
        Ok((result, bucket)) => {
            let logged = match record.filter(|_| bucket != DomDirty::Clean) {
                Some(record) => {
                    l.borrow_mut().push(record);
                    crate::Logged::Yes
                }
                None => crate::Logged::No,
            };
            trace_dirty(&host, args, bucket);
            note_mutation(m, bucket, write_kind(args), || node_label(&host, args, 2));
            reach.mark(d, bucket, cause, logged);
            result
        }
        Err(name) => JsValue::String(name.to_string()),
    }
}

/// Record a write that dirtied the page (`bucket` not `Clean`).
pub(super) fn note_mutation(
    mutations: &RefCell<ScriptMutations>,
    bucket: DomDirty,
    kind: MutationKind,
    label: impl FnOnce() -> String,
) {
    if bucket != DomDirty::Clean {
        mutations.borrow_mut().record(kind, label);
    }
}


/// DOM §4.4 "clone a node": a detached copy with fresh NodeIds, its
/// descendants copied too when `deep`. A template's copy gets a content
/// fragment of its own, holding copies of the content when `deep`.
pub(super) fn clone_node(
    document: &Document,
    node: &Rc<Node>,
    deep: bool,
    templates: &mut HashMap<usize, Rc<Node>>,
) -> Rc<Node> {
    let copy = document.create_node(node.node_type.clone());
    if deep {
        for child in node.children() {
            copy.append_child(clone_node(document, &child, true, templates));
        }
    }
    // A clone is in its original's document.
    copy.set_owner(node.owner_document_id());
    if let Some(content) = templates.get(&node.id.raw()).cloned() {
        let content = clone_node(document, &content, deep, templates);
        // A template's contents are always the template contents' document's.
        content.set_owner(template_owner(document, templates));
        templates.insert(copy.id.raw(), content);
    }
    copy
}
