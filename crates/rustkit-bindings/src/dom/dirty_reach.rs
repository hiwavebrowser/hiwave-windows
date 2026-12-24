use super::query::is_connected;
use super::serialize::{is_html_element, is_in_html_content};
use super::{string_arg, DomHost};
use crate::{DomDirty, MutationKind, MutationRecord};
use rustkit_dom::{Document, Node, NodeType};
use rustkit_js::JsValue;
use std::collections::HashMap;
use std::rc::Rc;

/// Diagnostic (`RUST_LOG=rustkit_bindings::dom=trace`): the write that
/// dirtied the page, and whether its node (the parent, for a tree write) is
/// in the document at all.
pub(super) fn trace_dirty(host: &DomHost, args: &[JsValue], bucket: DomDirty) {
    if bucket == DomDirty::Clean || !tracing::enabled!(tracing::Level::TRACE) {
        return;
    }
    let node = host.node_at(args, 2);
    let connected = match (&node, args.first().and_then(|g| host.document_for(g))) {
        (Some(node), Some(document)) => is_connected(node, document),
        _ => false,
    };
    let tag = node.as_ref().and_then(|n| n.tag_name()).unwrap_or("").to_string();
    let detail: String = string_arg(args, 3).unwrap_or("").chars().take(48).collect();
    tracing::trace!(op = string_arg(args, 1).unwrap_or(""), %tag, connected, %detail, ?bucket, "DOM write dirtied the page");
}

/// The kind of a dirtying `write` op, for the relayout cause log.
pub(super) fn write_kind(args: &[JsValue]) -> MutationKind {
    match string_arg(args, 1) {
        Some("setAttr" | "removeAttr")
            if string_arg(args, 3).is_some_and(|name| name.eq_ignore_ascii_case("style")) =>
        {
            MutationKind::Style
        }
        Some("setAttr" | "removeAttr") => MutationKind::Attribute,
        Some("setText" | "setInnerText") => MutationKind::Text,
        _ => MutationKind::ChildList,
    }
}

/// The most characters of a tag name or an id the node label keeps.
const LABEL_PART_MAX: usize = 48;

/// `part` as the relayout log may print it: at most `LABEL_PART_MAX`
/// characters (an ellipsis marks the cut) and no control characters (each
/// becomes `?`). The page chooses its ids, so the log line it lands in must
/// not grow with them or take a newline from them.
pub(super) fn label_part(part: &str) -> String {
    let mut out: String = part
        .chars()
        .take(LABEL_PART_MAX)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if part.chars().nth(LABEL_PART_MAX).is_some() {
        out.push('…');
    }
    out
}

/// `tag#id` of the node at `args[index]` (the tag alone without an id,
/// empty for a non-element or a stale id): the relayout log's node label,
/// each part clipped by `label_part`.
pub(super) fn node_label(host: &DomHost, args: &[JsValue], index: usize) -> String {
    let Some(node) = host.node_at(args, index) else {
        return String::new();
    };
    let NodeType::Element {
        tag_name,
        attributes,
        ..
    } = &node.node_type
    else {
        return String::new();
    };
    match attributes.get("id") {
        Some(id) if !id.is_empty() => format!("{}#{}", label_part(tag_name), label_part(id)),
        _ => label_part(tag_name),
    }
}

/// Whether a script write can change a box of the published layout, which
/// decides whether a geometry read after it lays the page out again (LAT7).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Reach {
    /// It can: the read forces a layout.
    Seen,
    /// It cannot: the node is in no document, or inside a `display: none`
    /// subtree the write cannot show. The engine still lays it out when
    /// script settles (the bucket and the mutation log are kept), so what
    /// it builds next is the same; only the read in between is spared.
    Unseen,
    /// TREE-REUSE step (2): an inline `style` write that changed only paint properties
    /// (`paint_style_reads`, the read bits it carries). No box moves: only a read that sees
    /// the values (`getComputedStyle`, and a hit test after `opacity`) lays the page out.
    Paint(u8),
}

impl Reach {
    pub(super) fn mark(self, dirty: &crate::DirtyMark, bucket: DomDirty, cause: &'static str, logged: crate::Logged) {
        match self {
            Reach::Seen => dirty.mark(bucket, cause, logged),
            Reach::Unseen => dirty.mark_unseen(bucket, logged),
            Reach::Paint(reads) => dirty.mark_paint_style(bucket, cause, reads, logged),
        }
    }
}

/// Inline style properties a change of which moves no box (TREE-REUSE step (2)), with the reads
/// that see the change beyond `getComputedStyle`. Longhands and the one colour shorthand only:
/// `background` and `border` also set what lays out.
const PAINT_STYLE_PROPERTIES: &[(&str, u8)] = &[
    ("color", crate::LAYER_PAINT),
    ("background-color", crate::LAYER_PAINT),
    ("border-color", crate::LAYER_PAINT),
    ("border-top-color", crate::LAYER_PAINT),
    ("border-right-color", crate::LAYER_PAINT),
    ("border-bottom-color", crate::LAYER_PAINT),
    ("border-left-color", crate::LAYER_PAINT),
    ("outline-color", crate::LAYER_PAINT),
    ("text-decoration-color", crate::LAYER_PAINT),
    ("caret-color", crate::LAYER_PAINT),
    ("opacity", crate::LAYER_PAINT | crate::LAYER_STACKING),
    // STYLE-PAINT-CHECK: the background longhands draw inside the box they belong to
    // (`background-attachment` is left out: `fixed` paints against the viewport). An image that
    // must be fetched (`url(`) is not taken, in the written value or in a custom property's.
    ("background-image", crate::LAYER_PAINT),
    ("background-position", crate::LAYER_PAINT),
    ("background-position-x", crate::LAYER_PAINT),
    ("background-position-y", crate::LAYER_PAINT),
    ("background-size", crate::LAYER_PAINT),
    ("background-repeat", crate::LAYER_PAINT),
    ("background-origin", crate::LAYER_PAINT),
    ("background-clip", crate::LAYER_PAINT),
    ("fill", crate::LAYER_PAINT),
    ("stroke", crate::LAYER_PAINT),
    ("stop-color", crate::LAYER_PAINT),
    ("flood-color", crate::LAYER_PAINT),
    ("lighting-color", crate::LAYER_PAINT),
];

/// STYLE-PAINT-CHECK: the transform properties. A transform moves no box in the layout, but the
/// rects, hit tests and scroll extents see it (`LAYER_TRANSFORM`); and one that comes or goes
/// changes what the box establishes (a containing block for fixed and absolute descendants, a
/// stacking context), so only a change between two transforms is taken.
const TRANSFORM_STYLE_PROPERTIES: &[&str] = &["transform", "translate", "rotate", "scale", "transform-origin"];

/// STYLE-PAINT-CHECK, the shared check: the read bits of a change of `property` from `old` to
/// `new` (`None`: not declared) when it moves no box ([`crate::LAYER_PAINT`], with
/// [`crate::LAYER_STACKING`] for `opacity` and [`crate::LAYER_TRANSFORM`] for a transform), or
/// `None` when it may. A custom property is not answered here (its uses decide:
/// `custom_property_uses`). The forced-read path and the engine's own uses of custom properties
/// ask the same table.
pub fn paint_property_reads(property: &str, old: Option<&str>, new: Option<&str>) -> Option<u8> {
    let fetches = |v: Option<&str>| v.is_some_and(|v| v.to_ascii_lowercase().contains("url("));
    if fetches(old) || fetches(new) {
        return None;
    }
    if TRANSFORM_STYLE_PROPERTIES.contains(&property) {
        let establishes = |v: Option<&str>| {
            v.is_some_and(|v| {
                let v = v.trim().to_ascii_lowercase();
                !v.is_empty() && v != "none" && !v.contains("var(") && !v.contains("inherit") && !v.contains("unset")
                    && !v.contains("initial") && !v.contains("revert")
            })
        };
        return (property == "transform-origin" || (establishes(old) && establishes(new)))
            .then_some(crate::LAYER_TRANSFORM | crate::LAYER_PAINT);
    }
    PAINT_STYLE_PROPERTIES.iter().find(|(p, _)| *p == property).map(|(_, bits)| *bits)
}

/// The read bits of a property that uses a custom property's value (`var(--x)` in its value):
/// as [`paint_property_reads`], for a value that is a transform on both sides; `None` when it
/// may move a box (a custom property's own declarations are not asked).
pub fn var_use_reads(property: &str) -> Option<u8> {
    match TRANSFORM_STYLE_PROPERTIES.contains(&property) {
        true => Some(crate::LAYER_TRANSFORM | crate::LAYER_PAINT),
        false => paint_property_reads(property, None, None),
    }
}

/// An inline style's declarations as `name -> value` (ordinary names ASCII-lowercased, the last of a name
/// wins), or `None` when the text holds anything a split on `;` and `:` could misread: a quote, an
/// escape, a comment, a brace, or brackets left open across a `;`.
fn plain_declarations(text: &str) -> Option<HashMap<String, String>> {
    if text.contains(['"', '\'', '\\', '{', '}']) || text.contains("/*") {
        return None;
    }
    let mut declarations = HashMap::new();
    for declaration in text.split(';') {
        let declaration = declaration.trim();
        if declaration.is_empty() {
            continue;
        }
        if declaration.matches('(').count() != declaration.matches(')').count() {
            return None;
        }
        let (name, value) = declaration.split_once(':')?;
        // Keep case-distinct declarations separate until their changes are
        // classified. Otherwise a later --a can hide a write to --A.
        let name = name.trim();
        let name = if name.starts_with("--") { name.to_owned() } else { name.to_ascii_lowercase() };
        declarations.insert(name, value.trim().to_string());
    }
    Some(declarations)
}

/// Cheap admission check for keeping a layout after repeated measurements.
/// The engine still checks selector dependencies and the computed styles.
pub fn inline_size_change(old: Option<&str>, new: Option<&str>) -> bool {
    let (Some(old), Some(new)) = (plain_declarations(old.unwrap_or("")), plain_declarations(new.unwrap_or(""))) else {
        return false;
    };
    let mut changed = false;
    for name in old.keys().chain(new.keys()) {
        if old.get(name) != new.get(name) {
            if !matches!(name.as_str(), "width" | "height") {
                return false;
            }
            changed = true;
        }
    }
    changed
}

/// The read bits of a write of `node`'s `style` attribute from `old` to `new` (`None`: removed)
/// when every declaration it adds, removes or changes is a paint property
/// (`PAINT_STYLE_PROPERTIES`); `None` when one may move a box, or when the page has a rule that
/// reads the attribute or a `:has()` (`DomHost::style_attr_rules`), through which the write can
/// change which rules match.
pub(super) fn paint_style_reads(host: &DomHost, node: &Rc<Node>, old: Option<&str>, new: Option<&str>) -> Option<u8> {
    if host.style_attr_rules.as_ref().is_none_or(|rules| rules(node, old, new)) {
        return None;
    }
    let old = plain_declarations(old.unwrap_or(""))?;
    let new = plain_declarations(new.unwrap_or(""))?;
    let mut reads = 0;
    for name in old.keys().chain(new.keys()) {
        let (was, is) = (old.get(name).map(String::as_str), new.get(name).map(String::as_str));
        if was == is {
            continue;
        }
        reads |= match name.starts_with("--") {
            // STYLE-PAINT-CHECK: a custom property reads as its uses do. One that comes or goes
            // can turn a `var()` without a fallback invalid, and a transform then `none`.
            true => {
                let probe = host.custom_property_uses.as_ref()?;
                let uses = probe(node, name)?;
                let fetches = |v: Option<&str>| v.is_some_and(|v| v.to_ascii_lowercase().contains("url("));
                // A transform use is inside a transform function (a whole-value use moves boxes:
                // `custom_property_uses`). There the value stays valid, and the transform a
                // transform, when both sides are one number of the same unit; `none`, a keyword or
                // a change of unit can make it invalid, so `none`, and the box stops establishing
                // a containing block.
                if fetches(was) || fetches(is) || (uses & crate::LAYER_TRANSFORM != 0 && !same_numeric_kind(was, is)) {
                    return None;
                }
                // The computed style sees the value, used or not.
                uses | crate::LAYER_PAINT
            }
            false => paint_property_reads(name, was, is)?,
        };
    }
    (reads != 0).then_some(reads)
}

/// Both values one number with the same unit (`1.2` and `0.5`, `10px` and `-3px`).
fn same_numeric_kind(was: Option<&str>, is: Option<&str>) -> bool {
    fn unit(v: &str) -> Option<String> {
        let v = v.trim();
        let digits = v.trim_start_matches(['+', '-']);
        let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        if rest.len() == digits.len() || digits.matches('.').count() > 1 {
            return None;
        }
        let unit = rest.to_ascii_lowercase();
        (unit.is_empty() || unit == "%" || unit.chars().all(|c| c.is_ascii_alphabetic())).then_some(unit)
    }
    match (was.and_then(unit), is.and_then(unit)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// C2X-ROOT-CLASS-PAINT: whether a write of an element's `class` from `old` to `new` (`None`:
/// removed) changes only classes whose rules declare colours only (`DomHost::paint_classes`), so
/// no box moves. A write that changes no class is not one (it marks nothing anyway).
pub(super) fn paint_class_write(host: &DomHost, old: Option<&str>, new: Option<&str>) -> bool {
    let Some(paint) = host.paint_classes.as_ref() else {
        return false;
    };
    // Shadow trees' sheets and `:host-context()` are outside the engine's index.
    if host.document.as_ref().is_none_or(|d| d.has_shadow_roots()) {
        return false;
    }
    fn split(v: Option<&str>) -> std::collections::HashSet<&str> {
        v.unwrap_or("").split_ascii_whitespace().collect()
    }
    let (before, after) = (split(old), split(new));
    let mut changed = before.symmetric_difference(&after).peekable();
    changed.peek().is_some() && changed.all(|class| paint(class))
}

/// Elements a write under or to which may change something outside its
/// box even when hidden: sheets, metadata, scripts, templates and slots,
/// what a select or a picture draws from, replaced and embedded content,
/// and the root elements.
const UNSEEN_DENIED: &[&str] = &[
    "html", "head", "body", "style", "link", "meta", "base", "title", "script", "noscript", "template",
    "slot", "select", "option", "optgroup", "datalist", "picture", "source", "track", "img", "video",
    "audio", "canvas", "iframe", "frame", "object", "embed", "input", "textarea", "label", "form",
    "details", "summary", "dialog", "svg", "math",
];

/// In the document, a shadow tree's nodes through their host.
pub(crate) fn rendered_connected(node: &Rc<Node>, document: &Document) -> bool {
    let root = document.root().id;
    let mut current = Some(node.clone());
    while let Some(n) = current {
        if n.id == root {
            return true;
        }
        current = n.parent().or_else(|| n.shadow_host());
    }
    false
}

/// Whether a write to `container` itself (its attributes, children or
/// text) is inside a `display: none` subtree of the published layout that
/// it cannot show: a strict ancestor of `container` computed `display:
/// none`, and every element from `container` up to it a plain HTML element
/// (`UNSEEN_DENIED`). Only answered from what is already known: the
/// layout must be current (no write since it), its computed styles built
/// or formattable (a read built them; LAT8 formats each on its read), the page without `:has()` rules or shadow roots.
/// Anything else answers no, and the read lays out as before.
fn under_hidden(host: &DomHost, container: &Rc<Node>, dirty: &crate::DirtyMark) -> bool {
    if dirty.written_since_layout()
        || host.geometry_source.is_some()
        || (host.computed_lines.is_none() && host.computed.borrow().is_empty())
    {
        return false;
    }
    // #1670 R1: while the view holds a hidden subtree's style note (the last
    // build walked, or a restyle kept notes from an earlier walk), a write
    // here can make a note a read would find stale; the write must reach the
    // next read. With no note held a read styles them afresh
    // (`style_hidden_if_unstyled`), so LAT7 keeps its saving on pages that
    // never read a hidden style.
    if host.hidden_styles.as_ref().is_some_and(|h| h.walked.get() || h.held.get()) {
        return false;
    }
    if host.document.as_ref().is_none_or(|d| d.has_shadow_roots()) {
        return false;
    }
    if host.has_rules.as_ref().is_none_or(|has| has()) {
        return false;
    }
    let plain = |n: &Rc<Node>| {
        is_html_element(n) && n.tag_name().is_some_and(|t| !UNSEEN_DENIED.iter().any(|d| t.eq_ignore_ascii_case(d)))
    };
    let display_none = |lines: &str| lines.lines().any(|l| l == "display\tnone");
    if !plain(container) {
        return false;
    }
    // A box of its own: shown.
    if host.geometry.contains_key(&container.id.raw()) {
        return false;
    }
    // Up to the first ancestor with a box (shown) or computed `display:
    // none` (hidden). A box-less ancestor in between is styled but not
    // decisive: `display: contents`, a dropped empty box, or (YAHOO-Y1)
    // an element under the hidden one, which now publishes its own style.
    let mut up = container.parent();
    while let Some(n) = up {
        if !plain(&n) {
            return false;
        }
        if host.geometry.contains_key(&n.id.raw()) {
            return false;
        }
        if host.computed_of(n.id.raw()).is_some_and(|l| display_none(&l)) {
            return true;
        }
        up = n.parent();
    }
    false
}

/// What a `write` op would reach, and its cause name for the forced-layout
/// log, read before the write (a `textContent` write takes the children
/// out).
pub(super) fn write_reach(host: &DomHost, args: &[JsValue], dirty: &crate::DirtyMark) -> (Reach, &'static str) {
    let Some(node) = host.node_at(args, 2) else {
        return (Reach::Seen, "other");
    };
    let op = string_arg(args, 1).unwrap_or("");
    let cause = match op {
        "setAttr" | "removeAttr" => match string_arg(args, 3).map(str::to_ascii_lowercase).as_deref() {
            Some("class") => "class",
            Some("style") => "style",
            _ => "attribute",
        },
        "setHTML" => "html",
        _ => "text",
    };
    let Some(document) = args.first().and_then(|g| host.document_for(g)) else {
        return (Reach::Seen, cause);
    };
    if !rendered_connected(&node, document) {
        return (Reach::Unseen, cause);
    }
    let container = if node.is_element() { Some(node.clone()) } else { node.parent() };
    match container {
        Some(c) if under_hidden(host, &c, dirty) => (Reach::Unseen, cause),
        _ if cause == "class" && is_html_element(&node) => {
            let new = (op == "setAttr").then(|| string_arg(args, 4).unwrap_or(""));
            let old = node.get_attribute("class");
            match paint_class_write(host, old.as_deref(), new) {
                true => (Reach::Paint(crate::LAYER_PAINT), cause),
                false => (Reach::Seen, cause),
            }
        }
        _ if cause == "style" && is_html_element(&node) => {
            let new = (op == "setAttr").then(|| string_arg(args, 4).unwrap_or(""));
            let old = node.get_attribute("style");
            match paint_style_reads(host, &node, old.as_deref(), new) {
                Some(reads) => (Reach::Paint(reads), cause),
                None => (Reach::Seen, cause),
            }
        }
        _ if cause == "attribute" && unread_metadata_attribute(host, &node, document, args) => (Reach::Unseen, cause),
        _ => (Reach::Seen, cause),
    }
}

/// CNN-REPLAY-30S: whether a `data-*` attribute write on `node` changes no style: no rule of the
/// document's sheets reads the name (`DomHost::attr_rules`). A `data-*` attribute has no
/// presentational hint and no user-agent rule, so only the page's rules can read it. A document
/// with shadow roots is left out (a shadow tree's `:host([..])`, `::slotted([..])` or
/// `:host-context([..])` can read a light-tree element's attribute, and the probe knows the
/// document's sheets only). cnn marks each article link `data-zion-processed` and then reads its
/// `innerText`: every write forced a whole-page build.
fn unread_metadata_attribute(host: &DomHost, node: &Rc<Node>, document: &Document, args: &[JsValue]) -> bool {
    let Some(name) = string_arg(args, 3).map(str::to_ascii_lowercase) else {
        return false;
    };
    if !node.is_element() || document.has_shadow_roots() {
        return false;
    }
    // The accessibility tree observes ARIA independently of geometry.
    // Do not leave a pending layout for the next observer's rect read.
    if !name.starts_with("data-")
        && !(name.starts_with("aria-") && is_in_html_content(node)
            && node.get_attribute("style").is_none_or(|s| !s.contains(['(', '\\'])))
    {
        return false;
    }
    host.attr_rules.as_ref().is_some_and(|reads| !reads(&name))
}

/// `write_reach` for a `mutate` op: an insert of a node from no document
/// into none, or into a hidden subtree, and a removal from either.
pub(super) fn mutate_reach(host: &DomHost, args: &[JsValue], dirty: &crate::DirtyMark) -> (Reach, &'static str) {
    let cause = match string_arg(args, 1) {
        Some("remove") => "remove",
        _ => "insert",
    };
    let (Some(parent), Some(node), Some(document)) = (
        host.node_at(args, 2),
        host.node_at(args, 3),
        args.first().and_then(|g| host.document_for(g)),
    ) else {
        return (Reach::Seen, cause);
    };
    let node_in = cause == "insert" && rendered_connected(&node, document);
    if node_in {
        // A move takes it out of where it was laid out.
        return (Reach::Seen, cause);
    }
    if !rendered_connected(&parent, document) || under_hidden(host, &parent, dirty) {
        return (Reach::Unseen, cause);
    }
    (Reach::Seen, cause)
}

/// `__rustkit_dom_write(gen, op, id, a, b)`: the write, its mutation record, its trace and its dirty
/// mark. A string answer is the DOMException name to throw. The inline style's native write
/// (`__rustkit_style_write`) takes this same path.
/// Push a [`MutationKind::Tree`] record on `shadow_host` (#2950), when the page has a log.
pub(crate) fn log_tree(host: &DomHost, shadow_host: &Rc<Node>) -> crate::Logged {
    match host.mutation_log.as_ref() {
        Some(log) => {
            log.borrow_mut().push(MutationRecord {
                node: shadow_host.id.raw() as usize,
                kind: MutationKind::Tree,
                attr: None,
                old: None,
                child: None,
                gap: None,
            });
            crate::Logged::Yes
        }
        None => crate::Logged::No,
    }
}

/// LAT7c: the reads a Web Animations layer write of `props` reaches, or
/// `None` when one of them is one layout reads (the boxes may move). The
/// paint properties are the engine's paint-only animation frame's
/// (`animations::is_paint_prop`).
pub(super) fn layer_reads<'a>(props: impl Iterator<Item = &'a str>) -> Option<u8> {
    let mut reads = 0;
    for prop in props {
        reads |= match prop {
            "opacity" | "color" | "background-color" | "border-top-color" | "border-right-color"
            | "border-bottom-color" | "border-left-color" => crate::LAYER_PAINT,
            "transform" | "translate" | "rotate" | "scale" => crate::LAYER_PAINT | crate::LAYER_TRANSFORM,
            _ => return None,
        };
    }
    Some(reads)
}
