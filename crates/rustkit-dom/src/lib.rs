//! # RustKit DOM
//!
//! DOM implementation for the RustKit browser engine.
//! Uses `rustkit-html` (our own HTML5 parser) and constructs a traversable DOM tree.
//!
//! ## Design Goals
//!
//! 1. **Spec-compliant parsing**: rustkit-html implements the HTML5 parsing algorithm
//! 2. **Efficient tree structure**: Arena-based allocation for cache-friendly traversal
//! 3. **Query support**: Element lookup by ID, class, tag name
//! 4. **Mutation support**: Node insertion, removal, attribute modification
//! 5. **Event dispatch**: DOM Events with capture/bubble phases

pub mod attr_map;
pub mod events;
pub mod clipboard;
pub mod forms;
pub mod images;
pub mod shadow;
mod svg_names;

pub use events::{
    AddEventListenerOptions, DomEvent, Event, EventDispatcher, EventId, EventListenerCallback,
    EventPhase, EventTarget, FocusEventData, InputEventData, KeyboardEventData, MouseEventData,
};
pub use forms::{
    CheckableState, FormDataEntry, FormDataValue, FormEnctype, FormMethod, FormState, InputType,
    EditCommand, EditOutcome, KeyPlatform, SelectionDirection, SelectionRange, TextControlKind,
    TextEditState,
};
pub use images::{
    CrossOrigin, FaviconLink, ImageDecoding, ImageElement, ImageElementManager, ImageLoading,
    ImageLoadingState, PictureElement, PictureSource,
};
pub use attr_map::AttrMap;
pub use shadow::{is_valid_custom_element_name, ShadowRootInit, ShadowRootMode};

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicPtr, Ordering};
use thiserror::Error;
use tracing::debug;

thread_local! {
    static REMOVAL_ARMED: Cell<bool> = const { Cell::new(false) };
    /// META-REFERRER-STICKY: whether a `<meta name=referrer>` node was made on this thread (a page's
    /// nodes are all made on its engine thread; an attribute write makes a new node too). Until
    /// one is, an insertion skips the walk for one.
    static META_REFERRER_SEEN: Cell<bool> = const { Cell::new(false) };
    /// Counts every change to any tree on this thread (`mutation_generation`).
    static MUTATION_GENERATION: Cell<u64> = const { Cell::new(0) };
    /// Counts the changes that can move a form control (`form_generation`).
    static FORM_GENERATION: Cell<u64> = const { Cell::new(0) };
}

/// A number that changes whenever any DOM tree on this thread changes: a
/// child inserted or removed, a node's data replaced (attributes, text),
/// a shadow root attached or moved, adopted sheets set; and the document
/// state the cascade reads besides the tree: a `<style>` sheet's
/// `disabled`, `CSS.registerProperty`, and the custom element names that
/// are `:defined` (a define, or the load's settle). A node's data is
/// not interior-mutable, so these are the only ways a tree changes. Equal
/// readings mean no tree changed in between, so a cache derived from the
/// DOM (the engine's inline svg markup, LAT4b) may be taken as it is.
/// One counter per thread, not per document: a change to another
/// document only costs such a cache a check.
pub fn mutation_generation() -> u64 {
    MUTATION_GENERATION.with(Cell::get)
}

/// A number that changes whenever a form's listed elements may have changed
/// (`form.elements` in web_forms.js; NAV-FORMS-2 item 5): an element (or a
/// fragment) inserted or removed anywhere, or an element whose tag or `form`,
/// `id` or `type` attribute changed. Class, style, value and text writes and text
/// or comment inserts leave it, so a page that reads `form.elements` in a loop
/// while it edits the page keeps one walk. Whether an inserted subtree holds a
/// control is not checked: that would walk it on every insert. One counter per
/// thread, like [`mutation_generation`].
pub fn form_generation() -> u64 {
    FORM_GENERATION.with(Cell::get)
}

/// Note a tree change of `node` (inserted or removed) for [`form_generation`].
fn note_form_tree_change(node: &Node) {
    let leaf = matches!(
        node.node_type,
        NodeType::Text(_) | NodeType::Comment(_) | NodeType::ProcessingInstruction { .. } | NodeType::DocumentType { .. }
    );
    if !leaf {
        FORM_GENERATION.with(|g| g.set(g.get().wrapping_add(1)));
    }
}

/// Note a data change from `old` to `new` for [`form_generation`].
fn note_form_data_change(old: &NodeType, new: &NodeType) {
    let same = match (old, new) {
        (
            NodeType::Element { tag_name: a, attributes: x, .. },
            NodeType::Element { tag_name: b, attributes: y, .. },
        ) => a == b && ["form", "id", "type"].iter().all(|k| x.get(*k) == y.get(*k)),
        (NodeType::Element { .. }, _) | (_, NodeType::Element { .. }) => false,
        _ => true,
    };
    if !same {
        FORM_GENERATION.with(|g| g.set(g.get().wrapping_add(1)));
    }
}

pub(crate) fn note_mutation() {
    MUTATION_GENERATION.with(|g| g.set(g.get().wrapping_add(1)));
}

thread_local! {
    /// How deep in [`QueryScope`]s this thread is, and the outermost one's number.
    static QUERY_SCOPE: Cell<(u32, u64)> = const { Cell::new((0, 0)) };
}

/// One script query: a `querySelector`/`querySelectorAll`, a `matches`, a `closest` step. While
/// it lives no script runs, so the DOM and everything a selector reads of the page (checkedness,
/// focus, hover, the frame's document) stand still, and a matcher may share what it derives from
/// the tree between the elements of this query (NODE-MATCHES-NO-COPY). Nothing it shares may
/// outlive it: the next query has a new number ([`query_scope`]).
///
/// A scope entered inside another is part of the outer one (same number); only the outermost
/// one's end ends the query. In a debug build each scope asserts, as it ends, that no tree
/// changed while it lived: a change that comes to run mid-query fails loudly instead of being
/// matched against keys of the tree as it was.
pub struct QueryScope {
    generation: u64,
}

impl QueryScope {
    pub fn enter() -> Self {
        QUERY_SCOPE.with(|q| {
            let (depth, serial) = q.get();
            q.set((depth + 1, if depth == 0 { serial.wrapping_add(1) } else { serial }));
        });
        QueryScope { generation: mutation_generation() }
    }
}

impl Drop for QueryScope {
    fn drop(&mut self) {
        QUERY_SCOPE.with(|q| {
            let (depth, serial) = q.get();
            q.set((depth.saturating_sub(1), serial));
        });
        if !std::thread::panicking() {
            debug_assert_eq!(
                mutation_generation(),
                self.generation,
                "a DOM tree changed inside a script query's QueryScope"
            );
        }
    }
}

/// The number of the script query in progress on this thread, or `None` outside one
/// ([`QueryScope`]).
pub fn query_scope() -> Option<u64> {
    QUERY_SCOPE.with(|q| {
        let (depth, serial) = q.get();
        (depth > 0).then_some(serial)
    })
}

static REMOVAL_HOOK: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());

/// `parent tag`, `parent id` (empty when the element has none), subtree size.
pub type RemovalDiag = fn(&str, &str, usize);

/// The walk in [`Node::remove_from_parent`] runs only while this is set.
pub fn set_removal_armed(on: bool) {
    REMOVAL_ARMED.with(|cell| cell.set(on));
}

pub fn removal_armed() -> bool {
    REMOVAL_ARMED.with(Cell::get)
}

pub fn set_removal_hook(hook: Option<RemovalDiag>) {
    let ptr = match hook {
        Some(hook) => hook as *mut (),
        None => std::ptr::null_mut(),
    };
    REMOVAL_HOOK.store(ptr, Ordering::Relaxed);
}

/// A parent lost `nodes` descendants at once (innerHTML, textContent) or one
/// child whose own subtree is that large. No-op unless armed and `nodes` > 50.
pub fn note_large_clear(tag: &str, id: &str, nodes: usize) {
    if nodes <= 50 || !removal_armed() {
        return;
    }
    let ptr = REMOVAL_HOOK.load(Ordering::Relaxed);
    if ptr.is_null() {
        return;
    }
    // SAFETY: stored from a `RemovalDiag` function pointer. The engine
    // installs one static function for the process.
    let hook: RemovalDiag = unsafe { std::mem::transmute(ptr) };
    hook(tag, id, nodes);
}

/// Errors that can occur in DOM operations.
#[derive(Error, Debug)]
pub enum DomError {
    #[error("Parse error: {0}")]
    ParseError(String),

    #[error("Node not found")]
    NodeNotFound,

    #[error("Invalid operation: {0}")]
    InvalidOperation(String),
}

/// Unique identifier for a DOM node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(usize);

impl NodeId {
    /// Create a new NodeId.
    pub fn new(id: usize) -> Self {
        Self(id)
    }

    /// Get the raw ID value.
    pub fn raw(&self) -> usize {
        self.0
    }
}

/// Type of DOM node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeType {
    Document,
    DocumentType {
        name: String,
        public_id: String,
        system_id: String,
    },
    Element {
        tag_name: String,
        namespace: String,
        attributes: AttrMap,
    },
    Text(String),
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
    /// A script-created `DocumentFragment`. Never in the document tree:
    /// inserting one moves its children instead.
    DocumentFragment,
}

/// A DOM node.
#[derive(Debug)]
pub struct Node {
    /// Unique ID for this node.
    pub id: NodeId,
    /// Node type and associated data.
    pub node_type: NodeType,
    /// Parent node (weak reference to avoid cycles).
    parent: RefCell<Option<Weak<Node>>>,
    /// Child nodes.
    children: RefCell<Vec<Rc<Node>>>,
    /// Previous sibling.
    prev_sibling: RefCell<Option<Weak<Node>>>,
    /// Next sibling.
    next_sibling: RefCell<Option<Weak<Node>>>,
    /// Event target mixin for event handling.
    pub event_target: EventTarget,
    /// Shadow DOM: on a shadow host, its shadow root (owned); on a shadow
    /// root, its host (weak, so host and root do not keep each other
    /// alive). `None` on every other node (see `shadow.rs`).
    shadow: RefCell<Option<shadow::ShadowLink>>,
    /// CSS text of `adoptedStyleSheets`, in array order. Set on a
    /// `Document` node or a shadow root. Empty strings are disabled sheets
    /// and are not applied. The cascade reads this; it is not a `<style>`
    /// element, so it does not change the child count.
    adopted_styles: RefCell<Vec<String>>,
    /// How many times this node's child list changed: one of the events
    /// that end the sheet a `<style>` element owns (CSSOM "update a style
    /// block": Chromium makes a new, enabled `CSSStyleSheet` each time).
    /// Kept on every node, since a child list does not know its parent is
    /// a `<style>`. See [`Node::sheet_generation`].
    sheet_generation: Cell<u64>,
    /// How many times this node was inserted or removed. A connection
    /// change anywhere above a `<style>` ends its sheet too (a container
    /// detached and reinserted, or moved), so [`Node::sheet_generation`]
    /// sums this count over the element and every ancestor instead of
    /// walking the subtree at every mutation.
    connection_generation: Cell<u64>,
    /// How many times `adoptedStyleSheets` was set on this document or
    /// shadow root: equal readings, the same adopted texts.
    adopted_generation: Cell<u64>,
    /// The node's document (DOM "node document"), as the NodeId of its
    /// Document node; 0 when no path has said (unknown). The page's own
    /// Document node owns itself, and so does each other document here
    /// (one `DOMParser` or `createHTMLDocument` made, and the one that
    /// holds template contents). Set where a document makes a node, taken
    /// from the new parent whenever a node is inserted (the move adopts
    /// it), kept on removal and on a data write, copied by a clone. A
    /// reader that needs to know must treat 0 as "not the page's". See
    /// `set_owner`.
    owner: Cell<usize>,
    /// DOM-NODE-TABLE: script has a wrapper for this node (the bindings set it when they make
    /// one), so a sweep of a detached subtree looks for this node's wrapper.
    wrapped: Cell<bool>,
    /// META-REFERRER-STICKY, on a Document node only: the `<meta name=referrer>` policy set last
    /// (1 + its index in `REFERRER_POLICY_TOKENS`; 0 none). Set when a valid one is connected or a
    /// connected one's name or content changes; never cleared by a removal.
    meta_referrer: Cell<u8>,
}

thread_local! {
    /// DOM-NODE-TABLE: nodes that became the root of a detached subtree (removed from their
    /// parent, or put back by the bindings) since the bindings last swept (`take_detached`),
    /// each held until then: a wrapper of a node in the document has no handle of its own (the
    /// tree holds the node), so a removed tree must live until the sweep gives its wrappers a
    /// token. The count is how many sweeps of other documents passed it on.
    static DETACHED: RefCell<Vec<(Rc<Node>, u8)>> = const { RefCell::new(Vec::new()) };
}

/// How many sweeps of other documents a detached root is passed on by before it is let go: its
/// own document's sweep comes within its next turn, so a root still unclaimed is one whose
/// document is gone.
const DETACHED_PASSES: u8 = 64;

/// DOM-NODE-TABLE: note `node` as a detached root again (the bindings re-log a tree whose
/// wrappers they put back, for the next sweep to look at it afresh).
pub fn note_detached(node: &Rc<Node>) {
    DETACHED.with(|d| d.borrow_mut().push((node.clone(), 0)));
}

/// DOM-NODE-TABLE: pass `node` on to the next sweep (another document's root, seen by a sweep
/// that is not its own); let go of it once it has been passed on `DETACHED_PASSES` times.
pub fn pass_detached(node: &Rc<Node>, passes: u8) {
    if passes < DETACHED_PASSES {
        DETACHED.with(|d| d.borrow_mut().push((node.clone(), passes + 1)));
    }
}

/// DOM-NODE-TABLE: the nodes that became a detached root since the last call, still without a
/// parent (a node inserted again since is left out), each once, with its pass count.
pub fn take_detached() -> Vec<(Rc<Node>, u8)> {
    let noted = DETACHED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    let mut seen = std::collections::HashSet::with_capacity(noted.len());
    let mut out = Vec::new();
    for (node, passes) in noted {
        if node.parent().is_none() && seen.insert(Rc::as_ptr(&node)) {
            out.push((node, passes));
        }
    }
    out
}

/// DOM-NODE-TABLE: whether any node became a detached root since the last `take_detached`.
pub fn detached_pending() -> bool {
    DETACHED.with(|d| !d.borrow().is_empty())
}

impl Node {
    /// DOM-NODE-TABLE: script has a wrapper for this node.
    pub fn set_wrapped(&self) {
        self.wrapped.set(true);
    }

    /// DOM-NODE-TABLE: the root of the detached tree this node is in, or `None` when it is in
    /// a document (its root is a Document node).
    pub fn detached_root(self: &Rc<Self>) -> Option<Rc<Node>> {
        let mut at = self.clone();
        loop {
            let up = at.parent().or_else(|| at.shadow_host());
            match up {
                Some(p) => at = p,
                None => break,
            }
        }
        (!matches!(at.node_type, NodeType::Document)).then_some(at)
    }

    /// DOM-NODE-TABLE: the ids of this node and its descendants (shadow trees included) that
    /// script has wrappers for, in tree order.
    pub fn wrapped_ids(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.collect_wrapped(&mut out);
        out
    }

    fn collect_wrapped(&self, out: &mut Vec<NodeId>) {
        if self.wrapped.get() {
            out.push(self.id);
        }
        if let Some(root) = self.shadow_root() {
            root.collect_wrapped(out);
        }
        for child in self.children.borrow().iter() {
            child.collect_wrapped(out);
        }
    }

    /// Create a new node.
    pub fn new(id: NodeId, node_type: NodeType) -> Rc<Self> {
        if !META_REFERRER_SEEN.with(Cell::get)
            && matches!(&node_type, NodeType::Element { tag_name, attributes, .. }
                if tag_name.eq_ignore_ascii_case("meta")
                    && attributes.get("name").is_some_and(|n| n.trim().eq_ignore_ascii_case("referrer")))
        {
            META_REFERRER_SEEN.with(|seen| seen.set(true));
        }
        Rc::new(Self {
            id,
            node_type,
            parent: RefCell::new(None),
            children: RefCell::new(Vec::new()),
            prev_sibling: RefCell::new(None),
            next_sibling: RefCell::new(None),
            event_target: EventTarget::new(),
            shadow: RefCell::new(None),
            adopted_styles: RefCell::new(Vec::new()),
            sheet_generation: Cell::new(0),
            connection_generation: Cell::new(0),
            adopted_generation: Cell::new(0),
            owner: Cell::new(0),
            wrapped: Cell::new(false),
            meta_referrer: Cell::new(0),
        })
    }

    /// The NodeId of this node's Document node, 0 when unknown.
    pub fn owner_document_id(&self) -> usize {
        self.owner.get()
    }

    /// Give this node and everything under it the document `owner` (a
    /// subtree always has one document). Shadow trees follow their host.
    pub fn set_owner(&self, owner: usize) {
        if self.owner.get() == owner {
            return;
        }
        self.owner.set(owner);
        let mut pending: Vec<Rc<Node>> = self.children.borrow().iter().cloned().collect();
        pending.extend(self.shadow_root());
        while let Some(node) = pending.pop() {
            node.owner.set(owner);
            pending.extend(node.children.borrow().iter().cloned());
            pending.extend(node.shadow_root());
        }
    }

    /// The document whose nodes a node inserted under this one joins:
    /// this node's own document (a Document node owns itself).
    fn document_for_children(&self) -> usize {
        self.owner.get()
    }

    /// The current lifetime of this element's sheet: changes whenever the
    /// element's children change or it, or any ancestor, is inserted or
    /// removed. Two reads of one element are the same sheet iff they are
    /// equal: every event adds one to a count on the chain, so the sum
    /// only grows (a `wrapping_add` that never wraps in practice; script
    /// reads it as a JS number, exact below 2^53, which no page reaches).
    /// A `<style>`'s `sheet.disabled` is recorded against this number
    /// ([`Document::set_style_sheet_disabled`]) and dies with the sheet.
    pub fn sheet_generation(&self) -> u64 {
        let mut generation = self.sheet_generation.get().wrapping_add(self.connection_generation.get());
        let mut node = self.parent();
        while let Some(ancestor) = node {
            generation = generation.wrapping_add(ancestor.connection_generation.get());
            node = ancestor.parent();
        }
        generation
    }

    fn end_sheet(&self) {
        self.sheet_generation.set(self.sheet_generation.get().wrapping_add(1));
    }

    fn moved(&self) {
        self.connection_generation.set(self.connection_generation.get().wrapping_add(1));
    }

    /// Replace the CSS text adopted by this document or shadow root.
    /// One string per `adoptedStyleSheets` entry, in order. An empty
    /// string is a disabled sheet and is skipped by style resolution.
    pub fn set_adopted_styles(&self, texts: Vec<String>) {
        note_mutation();
        self.adopted_generation.set(self.adopted_generation.get().wrapping_add(1));
        *self.adopted_styles.borrow_mut() = texts;
    }

    /// Changes whenever `set_adopted_styles` is called on this node.
    pub fn adopted_generation(&self) -> u64 {
        self.adopted_generation.get()
    }

    /// CSS text adopted by this document or shadow root, in array order.
    pub fn adopted_styles(&self) -> Vec<String> {
        self.adopted_styles.borrow().clone()
    }

    /// Get the tag name for element nodes.
    pub fn tag_name(&self) -> Option<&str> {
        match &self.node_type {
            NodeType::Element { tag_name, .. } => Some(tag_name),
            _ => None,
        }
    }

    /// Are the children the parser makes under this element in the SVG
    /// namespace: an SVG element that is not an HTML integration point.
    pub fn holds_svg_content(&self) -> bool {
        matches!(&self.node_type, NodeType::Element { tag_name, namespace, .. }
            if namespace == svg_names::SVG_NAMESPACE
                && !svg_names::is_html_integration_point(tag_name))
    }

    /// Get an attribute value.
    pub fn get_attribute(&self, name: &str) -> Option<&str> {
        match &self.node_type {
            NodeType::Element { attributes, .. } => attributes.get(name).map(|s| s.as_str()),
            _ => None,
        }
    }

    /// HTML style blocks with a non-CSS type do not own a stylesheet.
    pub fn has_css_type(&self) -> bool {
        self.get_attribute("type").is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("text/css"))
    }

    /// Get the text content.
    pub fn text_content(&self) -> String {
        let mut result = String::new();
        self.collect_text(&mut result);
        result
    }

    fn collect_text(&self, result: &mut String) {
        match &self.node_type {
            NodeType::Text(text) => result.push_str(text),
            _ => {
                for child in self.children.borrow().iter() {
                    child.collect_text(result);
                }
            }
        }
    }

    /// Is this an HTML `<title>` element (not an SVG one).
    pub fn is_title_element(&self) -> bool {
        matches!(&self.node_type, NodeType::Element { tag_name, namespace, .. }
            if tag_name.eq_ignore_ascii_case("title") && namespace != svg_names::SVG_NAMESPACE)
    }

    /// Is this, or anything under it, an HTML `<title>` element.
    pub fn holds_title_element(&self) -> bool {
        self.is_title_element() || self.children.borrow().iter().any(|child| child.holds_title_element())
    }

    /// Get parent node.
    pub fn parent(&self) -> Option<Rc<Node>> {
        self.parent.borrow().as_ref().and_then(|w| w.upgrade())
    }

    /// Get child nodes.
    pub fn children(&self) -> Vec<Rc<Node>> {
        self.children.borrow().clone()
    }

    /// Get first child.
    pub fn first_child(&self) -> Option<Rc<Node>> {
        self.children.borrow().first().cloned()
    }

    /// Get last child.
    pub fn last_child(&self) -> Option<Rc<Node>> {
        self.children.borrow().last().cloned()
    }

    /// Get previous sibling.
    pub fn previous_sibling(&self) -> Option<Rc<Node>> {
        self.prev_sibling
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
    }

    /// Get next sibling.
    pub fn next_sibling(&self) -> Option<Rc<Node>> {
        self.next_sibling
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
    }

    /// Check if this is an element node.
    pub fn is_element(&self) -> bool {
        matches!(self.node_type, NodeType::Element { .. })
    }

    /// Check if this is a text node.
    pub fn is_text(&self) -> bool {
        matches!(self.node_type, NodeType::Text(_))
    }

    /// Append a child node.
    pub fn append_child(self: &Rc<Self>, child: Rc<Node>) {
        note_mutation();
        note_form_tree_change(&child);
        self.end_sheet();
        child.moved();
        // An inserted node takes its new parent's document.
        child.set_owner(self.document_for_children());
        // Update child's parent
        *child.parent.borrow_mut() = Some(Rc::downgrade(self));

        // Update sibling links
        if let Some(last) = self.last_child() {
            *last.next_sibling.borrow_mut() = Some(Rc::downgrade(&child));
            *child.prev_sibling.borrow_mut() = Some(Rc::downgrade(&last));
        }

        // Add to children
        self.children.borrow_mut().push(child.clone());
        self.note_meta_referrer(&child);
    }

    /// META-REFERRER-STICKY: `inserted` (now under this node) sets its document's referrer policy
    /// if it is, or holds, a valid `<meta name=referrer>` and the tree it joined is a document's
    /// (HTML "update the referrer policy": on insertion; the last such meta in the subtree wins,
    /// as they are inserted in tree order). Nothing is cleared on removal.
    fn note_meta_referrer(self: &Rc<Self>, inserted: &Rc<Node>) {
        // No <meta name=referrer> made on this thread yet: no subtree can hold one (the common
        // insert pays one flag read, not a walk).
        if !META_REFERRER_SEEN.with(Cell::get) {
            return;
        }
        let mut last = None;
        let mut pending = vec![inserted.clone()];
        while let Some(node) = pending.pop() {
            // Any node may hold one (a fragment inserted whole); only an element is one.
            if let Some(token) = meta_referrer_token(&node) {
                last = Some(token);
            }
            // Children in reverse so the stack visits them in tree order.
            pending.extend(node.children.borrow().iter().rev().cloned());
        }
        if let Some(token) = last {
            if let Some(document) = self.document_node() {
                document.set_meta_referrer(token);
            }
        }
    }

    /// The Document node this node's tree hangs from, `None` when the tree is not a document's
    /// (a detached subtree; a shadow tree is not walked out of).
    fn document_node(self: &Rc<Self>) -> Option<Rc<Node>> {
        let mut at = self.clone();
        while let Some(up) = at.parent() {
            at = up;
        }
        matches!(at.node_type, NodeType::Document).then_some(at)
    }

    /// On a Document node: its `<meta name=referrer>` policy (`Document::meta_referrer_policy`).
    pub fn meta_referrer_policy(&self) -> Option<&'static str> {
        let i = self.meta_referrer.get();
        (i > 0).then(|| REFERRER_POLICY_TOKENS[usize::from(i) - 1])
    }

    fn set_meta_referrer(&self, token: &'static str) {
        if let Some(i) = REFERRER_POLICY_TOKENS.iter().position(|t| *t == token) {
            self.meta_referrer.set(i as u8 + 1);
        }
    }

    /// This node plus every descendant.
    pub fn subtree_len(&self) -> usize {
        1 + self
            .children
            .borrow()
            .iter()
            .map(|child| child.subtree_len())
            .sum::<usize>()
    }

    /// Remove this node from its parent.
    pub fn remove_from_parent(self: &Rc<Self>) {
        if removal_armed() {
            let nodes = self.subtree_len();
            if nodes > 50 {
                if let Some(parent) = self.parent() {
                    let tag = parent.tag_name().unwrap_or("-");
                    let id = parent.get_attribute("id").unwrap_or("");
                    note_large_clear(tag, id, nodes);
                }
            }
        }
        if let Some(parent) = self.parent() {
            note_mutation();
            note_form_tree_change(self);
            parent.end_sheet();
            self.moved();
            // Update sibling links
            if let Some(prev) = self.previous_sibling() {
                *prev.next_sibling.borrow_mut() = self.next_sibling.borrow().clone();
            }
            if let Some(next) = self.next_sibling() {
                *next.prev_sibling.borrow_mut() = self.prev_sibling.borrow().clone();
            }

            // Remove from parent's children
            parent.children.borrow_mut().retain(|c| !Rc::ptr_eq(c, self));

            // Clear our parent reference
            *self.parent.borrow_mut() = None;
            *self.prev_sibling.borrow_mut() = None;
            *self.next_sibling.borrow_mut() = None;
            // DOM-NODE-TABLE: a new detached root, for the bindings' next sweep.
            note_detached(self);
        }
    }

    /// Insert a child node before a reference node.
    pub fn insert_before(self: &Rc<Self>, new_child: Rc<Node>, reference: Rc<Node>) {
        note_mutation();
        note_form_tree_change(&new_child);
        // Find the index of the reference node
        let mut children = self.children.borrow_mut();
        let ref_idx = children.iter().position(|c| Rc::ptr_eq(c, &reference));

        if let Some(idx) = ref_idx {
            self.end_sheet();
            new_child.moved();
            new_child.set_owner(self.document_for_children());
            // Update new_child's parent
            *new_child.parent.borrow_mut() = Some(Rc::downgrade(self));

            // Update sibling links
            *new_child.next_sibling.borrow_mut() = Some(Rc::downgrade(&reference));
            if idx > 0 {
                let prev = &children[idx - 1];
                *new_child.prev_sibling.borrow_mut() = Some(Rc::downgrade(prev));
                *prev.next_sibling.borrow_mut() = Some(Rc::downgrade(&new_child));
            }
            *reference.prev_sibling.borrow_mut() = Some(Rc::downgrade(&new_child));

            // Insert into children
            children.insert(idx, new_child.clone());
            drop(children);
            self.note_meta_referrer(&new_child);
        } else {
            // Reference not found, append at end
            drop(children);
            self.append_child(new_child);
        }
    }
}

struct PublishedLinkSheet {
    serial: u64,
    text: Option<std::sync::Arc<str>>,
    generation: u64,
    // Opaque sheets have no text object to compare when href changes.
    opaque_href: Option<String>,
}

/// Original stylesheet positions relative to the scripts in the markup.
/// Collected during script discovery. A node a script creates has no entry
/// and participates immediately, wherever the script inserts it.
#[derive(Default)]
pub struct ParserSheets {
    after: HashMap<NodeId, usize>,
    last: usize,
}

impl ParserSheets {
    pub fn record(&mut self, owner: NodeId, scripts_before: usize) {
        if scripts_before > 0 {
            self.after.insert(owner, scripts_before);
            self.last = scripts_before;
        }
    }

    pub fn has_later_sheets(&self, script_index: usize) -> bool {
        script_index < self.last
    }
}

/// The referrer policy tokens a `<meta name=referrer>` may set (Referrer Policy §3).
pub const REFERRER_POLICY_TOKENS: [&str; 8] = [
    "no-referrer",
    "no-referrer-when-downgrade",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
    "unsafe-url",
];

/// The policy token `node` sets as a `<meta name=referrer>` (name and value matched without case or surrounding
/// space), or `None` when it is not one or its value is not a policy.
pub fn meta_referrer_token(node: &Node) -> Option<&'static str> {
    match &node.node_type {
        NodeType::Element { tag_name, attributes, .. }
            if tag_name.eq_ignore_ascii_case("meta")
                && attributes.get("name").is_some_and(|n| n.trim().eq_ignore_ascii_case("referrer")) =>
        {
            let value = attributes.get("content")?.trim().to_ascii_lowercase();
            REFERRER_POLICY_TOKENS.iter().copied().find(|t| *t == value)
        }
        _ => None,
    }
}

/// A complete DOM document.
pub struct Document {
    /// Root node of the document.
    root: Rc<Node>,
    /// All nodes indexed by ID. A `RefCell` so script can create nodes and
    /// replace a node's data through a shared `Rc<Document>`.
    ///
    /// DOM-NODE-TABLE: held weakly. A node lives while the tree, the engine or a script wrapper
    /// (through its native handle) holds it; a node nothing holds is freed, and its id answers
    /// `None` from then on. Ids are never reused (`next_id` only grows).
    nodes: RefCell<HashMap<NodeId, Weak<Node>>>,
    /// Inserts since the table last dropped its dead entries.
    nodes_since_prune: Cell<usize>,
    /// Small resource queries repeated by the live pump, including empty results.
    /// Weak entries never keep detached nodes or their wrappers alive.
    resource_tags: RefCell<HashMap<&'static str, (u64, Vec<Weak<Node>>)>>,
    /// DOM-NODE-TABLE: the nodes made since the bindings' last sweep, held until then. A host
    /// call that makes a node answers its id, and the wrapper that takes a handle on it comes
    /// after the call returns; until the turn's end nothing else may be holding it.
    nursery: RefCell<Vec<Rc<Node>>>,
    /// The media elements made with a `muted` attribute (HTML §4.8.11.10: the attribute
    /// seeds the element's `muted` when the element is created, by the parser or a clone,
    /// and never again). A `muted` attribute script sets later does not mute (Chrome 148).
    default_muted: RefCell<HashSet<NodeId>>,
    /// DOM-NODE-TABLE: the nodes script's wrappers hold, by id, with how many handles hold each.
    /// A handle names its node by id, not by `Rc`, because `replace_node_data` swaps the `Node`
    /// behind an id (an attribute or text write); the pin follows the swap.
    pinned: RefCell<HashMap<NodeId, (Rc<Node>, u32)>>,
    /// DOM-NODE-TABLE: nodes with pending activity, by id (`set_busy`): a detached tree holding
    /// one stays strong at the bindings' sweep, as one Rust holds does.
    busy: RefCell<Vec<NodeId>>,
    /// Elements indexed by ID attribute (weakly, as `nodes`).
    elements_by_id: RefCell<HashMap<String, Weak<Node>>>,
    /// Inserts into `elements_by_id` since its freed entries were last dropped (`by_id_put`).
    by_id_since_prune: Cell<usize>,
    /// Next node ID.
    next_id: Cell<usize>,
    /// How many shadow roots were ever attached in this document. Zero
    /// means no node has a shadow root, so tree walks can skip the shadow
    /// checks entirely.
    shadow_roots: Cell<usize>,
    /// The scripting flag the document was parsed with (HTML §13.2.3.5):
    /// its scripts run, so `<noscript>` holds text. Fragments parsed for
    /// its elements (`innerHTML`) follow it.
    scripting: Cell<bool>,
    /// Custom element names `customElements.define` has defined, for
    /// `:defined` (see `shadow.rs`, `define_custom_element`).
    defined_custom_elements: RefCell<std::collections::HashSet<String>>,
    /// The page's load has settled its custom element definitions (once
    /// per document; see `shadow.rs`, `settle_custom_element_definitions`).
    custom_element_definitions_settled: Cell<bool>,
    /// The names that settle found present and undefined, minus any
    /// defined since: `:defined` for the cascade only.
    settled_custom_elements: RefCell<std::collections::HashSet<String>>,
    /// `<style>` and `<link>` elements whose sheet script disabled
    /// (`sheet.disabled = true`), each with the [`Node::sheet_generation`]
    /// of the sheet that was. New children or a move make a new, enabled
    /// sheet (CSSOM: "update a style block"), so the flag holds only while
    /// the generation is the same. Keyed by the text instead, a sheet came
    /// back disabled when its text did (A -> B -> A; #964 R1 HOLD).
    disabled_style_sheets: RefCell<HashMap<NodeId, u64>>,
    /// Present only while a parser-blocking script runs before a stylesheet.
    parser_sheets: RefCell<Option<(Rc<ParserSheets>, usize)>>,
    /// The sheet each `<link rel=stylesheet>` has loaded, for the CSSOM
    /// (`cssRules`): a number that changes when the sheet does, and its
    /// text, `None` when script may not read it (another origin's sheet).
    /// The engine publishes them ([`Document::set_link_sheets`]); a link
    /// with no loaded sheet has no entry.
    link_sheets: RefCell<HashMap<NodeId, PublishedLinkSheet>>,
    link_sheet_serial: Cell<u64>,
    /// `CSS.registerProperty()` registrations, each as `@property` rule
    /// text, in call order (TRANS-F). The cascade reads them after the
    /// document's sheets; a name is registered once.
    registered_properties: RefCell<Vec<(String, String)>>,
}

/// The CSS text of a `<style>` element: its Text children, in order.
pub fn style_element_text(element: &Node) -> String {
    let mut text = String::new();
    for child in element.children() {
        if let NodeType::Text(s) = &child.node_type {
            text.push_str(s);
        }
    }
    text
}

/// Sink for building a Document from HTML parsing.
struct DocumentSink {
    doc: Document,
    /// Stack of open elements during parsing.
    open_elements: Vec<Rc<Node>>,
    /// A `<template shadowrootmode>` was seen: declarative shadow roots
    /// are attached once the parse is done (`shadow::attach_declarative`).
    saw_declarative_shadow: bool,
    /// A fragment whose context element holds SVG content.
    svg_fragment: bool,
    /// Attributes from a second `<html>`/`<body>` start tag (HTML
    /// §13.2.6.4.7), applied once the parse is done: a node's data is not
    /// interior-mutable, and swapping the node mid-parse would orphan the
    /// parser's references to the open element. Sound only while no script
    /// runs during `Document::parse_html` (scripts run after it). Streaming
    /// or `document.write` parsing would need the merge applied at once,
    /// i.e. interior-mutable attributes.
    attr_merges: Vec<(NodeId, Vec<(String, String)>)>,
}

impl DocumentSink {
    fn new() -> Self {
        Self {
            doc: Document::new(),
            open_elements: vec![],
            saw_declarative_shadow: false,
            svg_fragment: false,
            attr_merges: Vec::new(),
        }
    }

    /// Apply `attr_merges`: each attribute the element lacks is added, so
    /// the first value of a name wins.
    fn apply_attr_merges(&mut self) {
        for (id, attrs) in std::mem::take(&mut self.attr_merges) {
            let Some(node) = self.doc.get_node(id) else { continue };
            let NodeType::Element { tag_name, namespace, attributes } = &node.node_type else {
                continue;
            };
            let mut merged = attributes.clone();
            let mut changed = false;
            for (name, value) in attrs {
                if !merged.contains_key(&name) {
                    merged.insert(name, value);
                    changed = true;
                }
            }
            if changed {
                let data = NodeType::Element {
                    tag_name: tag_name.clone(),
                    namespace: namespace.clone(),
                    attributes: merged,
                };
                self.doc.replace_node_data(id, data);
            }
        }
    }

    /// The namespace and names of a parsed element under the current parent.
    /// `create_element` has no parent yet, so there `in_svg` is false.
    fn parsed_element(
        name: String,
        attrs: Vec<(String, String)>,
        in_svg: bool,
    ) -> (String, &'static str, AttrMap) {
        let svg = name == "svg" || (in_svg && !svg_names::breaks_out_of_svg(&name, &attrs));
        if svg {
            let attributes = attrs
                .into_iter()
                .map(|(k, v)| (svg_names::adjust_attribute_name(k), v))
                .collect();
            (svg_names::adjust_tag_name(name), svg_names::SVG_NAMESPACE, attributes)
        } else {
            (name, "http://www.w3.org/1999/xhtml", attrs.into_iter().collect())
        }
    }

    fn current_parent(&self) -> Rc<Node> {
        self.open_elements
            .last()
            .cloned()
            .unwrap_or_else(|| self.doc.root.clone())
    }

    fn create_node(&mut self, node_type: NodeType) -> Rc<Node> {
        let id = NodeId::new(self.doc.next_id.get());
        self.doc.next_id.set(self.doc.next_id.get() + 1);

        let node = Node::new(id, node_type);
        self.doc.table_insert(&node);
        self.doc.note_default_muted(&node);
        node
    }
}

impl rustkit_html::TreeSink for DocumentSink {
    type NodeId = Rc<Node>;

    fn doctype(&mut self, name: String, public_id: String, system_id: String) {
        let node = self.create_node(NodeType::DocumentType {
            name,
            public_id,
            system_id,
        });
        self.doc.root.append_child(node);
    }

    fn start_element(
        &mut self,
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    ) -> Self::NodeId {
        let parent = self.current_parent();
        let in_svg = if matches!(parent.node_type, NodeType::Document) {
            self.svg_fragment
        } else {
            parent.holds_svg_content()
        };
        let (tag_name, namespace, attributes) = Self::parsed_element(name, attrs, in_svg);
        if tag_name == "template" && attributes.contains_key("shadowrootmode") {
            self.saw_declarative_shadow = true;
        }

        let node = self.create_node(NodeType::Element {
            tag_name,
            namespace: namespace.to_string(),
            attributes,
        });

        // Index by ID attribute
        if let Some(id) = node.get_attribute("id") {
            self.doc.by_id_put(id, &node);
        }

        parent.append_child(node.clone());

        // Push onto stack for nested elements (but not void/self-closing elements)
        // CRITICAL: Void elements like <meta>, <br>, <img> must not stay on the stack
        // or they will corrupt the DOM tree by becoming incorrect parents
        if !self_closing {
            self.open_elements.push(node.clone());
        }

        node
    }

    fn end_element(&mut self, _name: String) {
        self.open_elements.pop();
    }

    fn text(&mut self, data: String) {
        if !data.is_empty() {
            let node = self.create_node(NodeType::Text(data));
            let parent = self.current_parent();
            parent.append_child(node);
        }
    }

    fn comment(&mut self, data: String) {
        let node = self.create_node(NodeType::Comment(data));
        let parent = self.current_parent();
        parent.append_child(node);
    }

    fn current_node(&self) -> Option<Self::NodeId> {
        self.open_elements.last().cloned()
    }

    fn reopen(&mut self, node: Self::NodeId) {
        self.open_elements.push(node);
    }

    fn remove_open(&mut self, node: Self::NodeId) {
        if let Some(at) = self.open_elements.iter().rposition(|n| Rc::ptr_eq(n, &node)) {
            self.open_elements.remove(at);
        }
    }

    fn add_attrs_if_missing(&mut self, target: Self::NodeId, attrs: Vec<(String, String)>) {
        self.attr_merges.push((target.id, attrs));
    }

    fn in_scope(&self, tag_name: &str) -> bool {
        for node in self.open_elements.iter().rev() {
            if node.tag_name() == Some(tag_name) {
                return true;
            }
        }
        false
    }

    fn pop_until(&mut self, tag_name: &str) {
        while let Some(node) = self.open_elements.last() {
            let should_stop = node.tag_name() == Some(tag_name);
            self.open_elements.pop();
            if should_stop {
                break;
            }
        }
    }

    fn close_p_element_in_button_scope(&mut self) {
        // Simplified: just pop until we find a p element
        while let Some(node) = self.open_elements.last() {
            let is_p = node.tag_name() == Some("p");
            self.open_elements.pop();
            if is_p {
                break;
            }
        }
    }

    fn reconstruct_active_formatting_elements(&mut self) {
        // Simplified: not implemented for this initial version
    }

    // ==================== AAA (Adoption Agency Algorithm) Methods ====================

    fn create_element(&mut self, name: String, attrs: Vec<(String, String)>) -> Self::NodeId {
        let (tag_name, namespace, attributes) = Self::parsed_element(name, attrs, false);
        self.create_node(NodeType::Element {
            tag_name,
            namespace: namespace.to_string(),
            attributes,
        })
    }

    fn append_child(&mut self, parent: Self::NodeId, child: Self::NodeId) {
        parent.append_child(child);
    }

    fn remove_from_parent(&mut self, node: Self::NodeId) {
        node.remove_from_parent();
    }

    fn reparent_children(&mut self, from: Self::NodeId, to: Self::NodeId) {
        // Move all children from 'from' to 'to'
        let children = from.children();
        for child in children {
            child.remove_from_parent();
            to.append_child(child);
        }
    }

    fn insert_before(&mut self, parent: Self::NodeId, node: Self::NodeId, reference: Option<Self::NodeId>) {
        if let Some(ref_node) = reference {
            parent.insert_before(node, ref_node);
        } else {
            parent.append_child(node);
        }
    }

    fn get_parent(&self, node: Self::NodeId) -> Option<Self::NodeId> {
        node.parent()
    }

    fn get_tag_name(&self, node: Self::NodeId) -> Option<String> {
        node.tag_name().map(|s| s.to_string())
    }
}

impl Document {
    /// Create a new empty document.
    pub fn new() -> Self {
        let root = Node::new(NodeId::new(0), NodeType::Document);
        let mut nodes = HashMap::new();
        nodes.insert(NodeId::new(0), Rc::downgrade(&root));

        Self {
            root,
            nodes: RefCell::new(nodes),
            nodes_since_prune: Cell::new(0),
            resource_tags: RefCell::new(HashMap::new()),
            nursery: RefCell::new(Vec::new()),
            default_muted: RefCell::new(HashSet::new()),
            pinned: RefCell::new(HashMap::new()),
            busy: RefCell::new(Vec::new()),
            elements_by_id: RefCell::new(HashMap::new()),
            by_id_since_prune: Cell::new(0),
            next_id: Cell::new(1),
            shadow_roots: Cell::new(0),
            scripting: Cell::new(false),
            defined_custom_elements: RefCell::new(std::collections::HashSet::new()),
            custom_element_definitions_settled: Cell::new(false),
            settled_custom_elements: RefCell::new(std::collections::HashSet::new()),
            disabled_style_sheets: RefCell::new(HashMap::new()),
            parser_sheets: RefCell::new(None),
            link_sheets: RefCell::new(HashMap::new()),
            link_sheet_serial: Cell::new(0),
            registered_properties: RefCell::new(Vec::new()),
        }
    }

    /// The engine parses the entire document before running its scripts.
    /// A blocking script can see only earlier markup sheets in its cascade.
    pub fn set_parser_sheets(&self, scope: Option<(Rc<ParserSheets>, usize)>) {
        // A forced layout made in this scope must not be reused outside it.
        note_mutation();
        *self.parser_sheets.borrow_mut() = scope;
    }

    pub fn sheet_waits_for_parser(&self, owner: NodeId) -> bool {
        self.parser_sheets.borrow().as_ref().is_some_and(|(order, index)| {
            order.after.get(&owner).is_some_and(|scripts_before| scripts_before > index)
        })
    }

    /// Set the `disabled` flag of a style or link element's sheet: the
    /// one the element owns now ([`Node::sheet_generation`]). A CSSOM edit
    /// rewrites the text, which ends that sheet, so web_cssom.js calls
    /// again after one.
    pub fn set_style_sheet_disabled(&self, element: &Node, disabled: bool) {
        note_mutation();
        let mut map = self.disabled_style_sheets.borrow_mut();
        if disabled {
            map.insert(element.id, element.sheet_generation());
        } else {
            map.remove(&element.id);
        }
    }

    /// Publish the loaded sheet of each `<link rel=stylesheet>`: the
    /// link, and the sheet's text when script may read its rules (`None`
    /// for another origin's sheet, whose `cssRules` throws). Replaces what
    /// was published: a link left out has no loaded sheet. A link whose
    /// sheet is the same text object keeps its number, so the CSSOM does
    /// not reparse it.
    pub fn set_link_sheets(&self, sheets: Vec<(NodeId, Option<std::sync::Arc<str>>)>) {
        let mut map = self.link_sheets.borrow_mut();
        let mut next = HashMap::with_capacity(sheets.len());
        for (owner, text) in sheets {
            let Some(node) = self.get_node(owner) else { continue };
            let opaque_href = if text.is_none() { node.get_attribute("href").map(str::to_owned) } else { None };
            let kept = map.get(&owner).filter(|was| match (&was.text, &text) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => was.opaque_href == opaque_href,
                _ => false,
            });
            let serial = match kept {
                Some(sheet) => sheet.serial,
                None => {
                    if map.contains_key(&owner) {
                        node.end_sheet();
                    }
                    self.link_sheet_serial.set(self.link_sheet_serial.get() + 1);
                    self.link_sheet_serial.get()
                }
            };
            next.insert(owner, PublishedLinkSheet { serial, text, generation: node.sheet_generation(), opaque_href });
        }
        // A removed or replaced sheet leaves its CSSOM wrapper (and its
        // disabled flag) behind. Republishing the same sheet keeps both.
        for owner in map.keys() {
            if !next.contains_key(owner) {
                if let Some(node) = self.get_node(*owner) {
                    node.end_sheet();
                }
            }
        }
        *map = next;
    }

    /// `<link>` element `element`'s loaded sheet as published by
    /// [`Document::set_link_sheets`]: its number (never 0) and its text,
    /// `None` when script may not read it. `None` when it has none.
    pub fn link_sheet(&self, element: &Node) -> Option<(u64, Option<std::sync::Arc<str>>)> {
        let sheets = self.link_sheets.borrow();
        let sheet = sheets.get(&element.id)?;
        (sheet.generation == element.sheet_generation()).then(|| (sheet.serial, sheet.text.clone()))
    }

    /// Moving a link (or its parent) or disabling it ends the association
    /// immediately. Reusing the fetched resource waits for link discovery,
    /// even if its URL and position among the other links are unchanged.
    pub fn link_sheet_needs_refresh(&self, element: &Node) -> bool {
        self.link_sheets.borrow().get(&element.id).is_some_and(|s| s.generation != element.sheet_generation())
    }

    /// Record a `CSS.registerProperty()` registration of `name` as `rule`
    /// (`@property` text). False when `name` is registered already (the
    /// caller throws `InvalidModificationError`).
    pub fn register_property(&self, name: &str, rule: String) -> bool {
        let mut list = self.registered_properties.borrow_mut();
        if list.iter().any(|(n, _)| n == name) {
            return false;
        }
        note_mutation();
        list.push((name.to_string(), rule));
        true
    }

    /// The `CSS.registerProperty()` registrations as `@property` text, in
    /// call order (empty when there are none).
    pub fn registered_property_rules(&self) -> String {
        self.registered_properties.borrow().iter().map(|(_, r)| r.as_str()).collect()
    }

    /// Whether the style or link element's sheet is disabled: script set
    /// the flag on this very sheet (its children and place in the tree are
    /// unchanged since).
    pub fn style_sheet_disabled(&self, element: &Node) -> bool {
        let map = self.disabled_style_sheets.borrow();
        if map.is_empty() {
            return false;
        }
        map.get(&element.id) == Some(&element.sheet_generation())
    }

    /// Parse HTML and create a document (new rustkit-html parser), with
    /// scripting off: what `DOMParser` and a page whose scripts do not run
    /// get, where `<noscript>` content is elements.
    pub fn parse_html(html: &str) -> Result<Self, DomError> {
        Self::parse_html_scripted(html, false)
    }

    /// Whether the document's scripts run (see `parse_html_scripted`).
    pub fn scripting(&self) -> bool {
        self.scripting.get()
    }

    /// `parse_html` with the scripting flag (HTML §13.2.3.5). On for a page
    /// whose scripts run: the contents of every `<noscript>` are then one
    /// text node, in the head and in the body, and nothing in them is an
    /// element (so nothing in them loads, runs or matches a selector).
    pub fn parse_html_scripted(html: &str, scripting: bool) -> Result<Self, DomError> {
        debug!(len = html.len(), "Parsing HTML (rustkit-html)");

        let sink = DocumentSink::new();
        let mut sink = rustkit_html::parse_scripted(html, sink, scripting)
            .map_err(|e| DomError::ParseError(e.to_string()))?;
        sink.doc.scripting.set(scripting);
        sink.apply_attr_merges();

        debug!(node_count = sink.doc.nodes.borrow().len(), "HTML parsed");
        // Declarative shadow DOM is a document-parser feature: the fragment
        // parser (`parse_fragment`, behind innerHTML) leaves the templates.
        if sink.saw_declarative_shadow {
            shadow::attach_declarative(&sink.doc);
        }
        Ok(sink.doc)
    }


    /// Get the document root.
    pub fn root(&self) -> &Rc<Node> {
        &self.root
    }

    /// Get the document element (<html>).
    pub fn document_element(&self) -> Option<Rc<Node>> {
        self.root
            .children()
            .into_iter()
            .find(|n| n.tag_name() == Some("html"))
    }

    /// Get the <head> element.
    pub fn head(&self) -> Option<Rc<Node>> {
        self.document_element()?
            .children()
            .into_iter()
            .find(|n| n.tag_name() == Some("head"))
    }

    /// The body element (HTML §3.1.3): the first child of the html element
    /// that is a `body` OR a `frameset` element, or None. A frameset
    /// document's body element is its frameset; callers that need a `<body>`
    /// specifically must check the tag.
    pub fn body(&self) -> Option<Rc<Node>> {
        if let Some(html_element) = self.document_element() {
            if let Some(body) = html_element
                .children()
                .into_iter()
                .find(|n| matches!(n.tag_name(), Some("body") | Some("frameset")))
            {
                return Some(body);
            }
        }

        // Fallback: search the entire document for a body element
        // This handles cases where the parser might incorrectly place the body
        // (e.g., as a sibling of html or nested incorrectly)
        self.get_elements_by_tag_name("body").into_iter().next()
    }

    /// Get element by ID.
    pub fn get_element_by_id(&self, id: &str) -> Option<Rc<Node>> {
        self.elements_by_id.borrow().get(id).and_then(Weak::upgrade)
    }

    /// DOM-NODE-TABLE: put `node` in the id table, first in wins, unless the entry's element was
    /// freed.
    fn by_id_first(&self, key: &str, node: &Rc<Node>) {
        let held = self.elements_by_id.borrow().get(key).is_some_and(|held| held.strong_count() > 0);
        if !held {
            self.by_id_put(key, node);
        }
    }

    /// Put `node` in the id table under `key`, whoever held it. Every insert goes through here
    /// (the tree builder's, fragments included, and a data write's), and every so often the
    /// entries of freed elements go, amortised as `table_insert` does: a data write no longer
    /// scans the table, which used to drop them (#1488).
    fn by_id_put(&self, key: &str, node: &Rc<Node>) {
        let mut by_id = self.elements_by_id.borrow_mut();
        by_id.insert(key.to_string(), Rc::downgrade(node));
        // Against the entries there were before these inserts, not the table's size: after a
        // prune that keeps live entries the count starts again from 0 while the size does not, so
        // `since >= len` would never come round again.
        let since = self.by_id_since_prune.get() + 1;
        if since >= by_id.len().saturating_sub(since).max(1024) {
            by_id.retain(|_, w| {
                #[cfg(test)]
                BY_ID_VISITS.with(|v| v.set(v.get() + 1));
                w.strong_count() > 0
            });
            self.by_id_since_prune.set(0);
        } else {
            self.by_id_since_prune.set(since);
        }
    }

    /// A `<video>` or `<audio>` made with a `muted` attribute is muted by default.
    fn note_default_muted(&self, node: &Rc<Node>) {
        if let NodeType::Element {
            tag_name,
            attributes,
            ..
        } = &node.node_type
        {
            if attributes.contains_key("muted")
                && (tag_name.eq_ignore_ascii_case("video")
                    || tag_name.eq_ignore_ascii_case("audio"))
            {
                self.default_muted.borrow_mut().insert(node.id);
            }
        }
    }

    /// Whether media element `id` was made with a `muted` attribute: its `muted` starts
    /// true (HTML §4.8.11.10). The attribute is not read again.
    pub fn default_muted(&self, id: NodeId) -> bool {
        self.default_muted.borrow().contains(&id)
    }

    /// DOM-NODE-TABLE: put `node` in the node table (weakly), and every so often drop the
    /// entries of freed nodes (amortised: after as many inserts as the table has entries).
    fn table_insert(&self, node: &Rc<Node>) {
        let mut table = self.nodes.borrow_mut();
        table.insert(node.id, Rc::downgrade(node));
        let since = self.nodes_since_prune.get() + 1;
        if since >= table.len().max(4096) {
            table.retain(|_, w| w.strong_count() > 0);
            self.nodes_since_prune.set(0);
        } else {
            self.nodes_since_prune.set(since);
        }
    }

    /// Get elements by tag name, in document order.
    ///
    /// Iterating `self.nodes` (a HashMap) here returned a RANDOM order per
    /// process, and callers that cascade stylesheets (`<style>`/`<link>`
    /// extraction) silently depend on document order — CSS rule order breaks
    /// ties, so random sheet order made identical renders differ run-to-run.
    pub fn get_elements_by_tag_name(&self, tag_name: &str) -> Vec<Rc<Node>> {
        // Bound both the vocabulary and the space per entry. Script can
        // request arbitrary tag names, and some pages have thousands of images.
        let resource = ["meta", "img", "base"].into_iter().find(|t| *t == tag_name);
        if let Some(tag) = resource {
            if let Some((generation, nodes)) = self.resource_tags.borrow().get(tag) {
                if *generation == mutation_generation() {
                    if let Some(result) = nodes.iter().map(Weak::upgrade).collect::<Option<Vec<_>>>() {
                        return result;
                    }
                }
            }
        }
        let mut result = Vec::new();
        // Compared in place: lowercasing every element's tag allocated once
        // per node, on every build's walk for `<style>` elements.
        self.traverse(|n| {
            if n.tag_name().is_some_and(|t| t.eq_ignore_ascii_case(tag_name)) {
                result.push(n.clone());
            }
        });
        if let Some(tag) = resource.filter(|_| result.len() <= 256) {
            self.resource_tags.borrow_mut().insert(
                tag,
                (mutation_generation(), result.iter().map(Rc::downgrade).collect()),
            );
        }
        result
    }

    /// Get elements by class name, in document order (see
    /// `get_elements_by_tag_name` for why traversal, not `nodes`, is used).
    pub fn get_elements_by_class_name(&self, class_name: &str) -> Vec<Rc<Node>> {
        let mut result = Vec::new();
        self.traverse(|n| {
            if n.get_attribute("class")
                .map(|c| c.split_whitespace().any(|cls| cls == class_name))
                .unwrap_or(false)
            {
                result.push(n.clone());
            }
        });
        result
    }

    /// DOM-NODE-TABLE: a script handle now holds node `id` (whatever `Node` the id names from
    /// now on). `false` when the id names no live node.
    pub fn pin(&self, id: NodeId) -> bool {
        let mut pinned = self.pinned.borrow_mut();
        if let Some(entry) = pinned.get_mut(&id) {
            entry.1 += 1;
            return true;
        }
        match self.get_node(id) {
            Some(node) => {
                pinned.insert(id, (node, 1));
                true
            }
            None => false,
        }
    }

    /// DOM-NODE-TABLE: a script handle let node `id` go.
    pub fn unpin(&self, id: NodeId) {
        let mut pinned = self.pinned.borrow_mut();
        if let Some(entry) = pinned.get_mut(&id) {
            entry.1 -= 1;
            if entry.1 == 0 {
                let gone = pinned.remove(&id);
                drop(pinned);
                drop(gone);
            }
        }
    }

    /// DOM-NODE-TABLE: how many owners other than script's pins hold `node`, not counting the
    /// caller's own `node`: the tree, the engine, a template, the nursery.
    pub fn held_from_rust(&self, node: &Rc<Node>) -> usize {
        let pinned = self.pinned.borrow().get(&node.id).is_some_and(|(n, _)| Rc::ptr_eq(n, node));
        (Rc::strong_count(node) - 1).saturating_sub(usize::from(pinned))
    }

    /// DOM-NODE-TABLE: the nodes with pending activity now, by id, replacing the last set: an
    /// `<img>` outside the document whose load is still out (HTML's "pending activity" keeps the
    /// element, so a preloader nothing holds still hears `load`). The engine sets it before each
    /// sweep; by id, because an attribute write swaps the `Node` behind one.
    pub fn set_busy(&self, ids: impl IntoIterator<Item = NodeId>) {
        let mut busy = self.busy.borrow_mut();
        busy.clear();
        busy.extend(ids);
    }

    /// DOM-NODE-TABLE: whether the tree `root` heads holds a node with pending activity.
    pub fn tree_has_busy(&self, root: &Rc<Node>) -> bool {
        let busy = self.busy.borrow();
        self.tree_holds_any(root, busy.iter().copied())
    }

    /// DOM-NODE-TABLE: whether the tree `root` heads holds any of the nodes `ids` name.
    pub fn tree_holds_any(&self, root: &Rc<Node>, ids: impl IntoIterator<Item = NodeId>) -> bool {
        ids.into_iter().any(|id| {
            let Some(mut top) = self.get_node(id) else {
                return false;
            };
            // Through a shadow root to its host, as the sweep's roots are hosts, not shadow roots.
            while let Some(up) = top.parent().or_else(|| top.shadow_host()) {
                top = up;
            }
            Rc::ptr_eq(&top, root)
        })
    }

    /// DOM-NODE-TABLE: let go of the nodes made since the last sweep (the bindings' sweep, at a
    /// turn's end, by when script has wrapped what it keeps).
    pub fn clear_nursery(&self) {
        let made = std::mem::take(&mut *self.nursery.borrow_mut());
        drop(made);
    }

    /// DOM-NODE-TABLE: the nodes made since the last sweep, let go of by the nursery (the
    /// caller holds them while it looks at the detached ones).
    pub fn take_nursery(&self) -> Vec<Rc<Node>> {
        std::mem::take(&mut *self.nursery.borrow_mut())
    }

    /// DOM-NODE-TABLE: whether the nursery holds any node (the bindings' sweep then has work).
    pub fn nursery_pending(&self) -> bool {
        !self.nursery.borrow().is_empty()
    }

    /// How many nodes of this document are alive: in its tree, or held by
    /// script or the engine (DOM-NODE-TABLE; a test's count).
    pub fn live_node_count(&self) -> usize {
        self.nodes.borrow().values().filter(|w| w.strong_count() > 0).count()
    }

    /// The document's `<meta name=referrer>` policy (META-REFERRER-STICKY): the one set last, when a
    /// valid meta was connected or a connected one's name or content changed, as Chrome 148 does;
    /// never reverted when the meta goes. A referrer policy token, or `None` when none was set.
    pub fn meta_referrer_policy(&self) -> Option<&'static str> {
        self.root.meta_referrer_policy()
    }

    /// Get node by ID: `None` for an id whose node was freed (DOM-NODE-TABLE).
    pub fn get_node(&self, id: NodeId) -> Option<Rc<Node>> {
        self.nodes.borrow().get(&id).and_then(Weak::upgrade)
    }

    /// Create a detached node with a fresh NodeId (`createElement`,
    /// `createTextNode`). It joins the node table, so it can be looked up
    /// by id before and after it is inserted.
    pub fn create_node(&self, node_type: NodeType) -> Rc<Node> {
        let id = NodeId::new(self.next_id.get());
        self.next_id.set(id.raw() + 1);
        let node = Node::new(id, node_type);
        self.table_insert(&node);
        self.note_default_muted(&node);
        // DOM-NODE-TABLE: made detached; held in the nursery until the bindings' next sweep,
        // which looks at the ones still without a parent (`take_nursery`).
        self.nursery.borrow_mut().push(node.clone());
        node
    }

    /// Replace the data of node `id` (its attributes, or its text) with
    /// `node_type`, keeping its NodeId and its place in the tree.
    ///
    /// A node's data is not interior-mutable, so this builds a new `Rc<Node>`
    /// with the same NodeId and splices it in where the old one was: parent,
    /// siblings, children, listeners and the node/id tables all move to it.
    /// The old `Rc` is left detached and empty. Anything that names nodes by
    /// NodeId (script wrappers, the engine's focus and layout identity) sees
    /// one node throughout. Returns the new node, or `None` for an unknown
    /// id or the document root.
    pub fn replace_node_data(&self, id: NodeId, node_type: NodeType) -> Option<Rc<Node>> {
        let old = self.get_node(id)?;
        if Rc::ptr_eq(&old, &self.root) {
            return None;
        }
        note_mutation();
        note_form_data_change(&old.node_type, &node_type);
        let new = Node::new(id, node_type);
        new.event_target.adopt_listeners(&old.event_target);
        *new.adopted_styles.borrow_mut() = std::mem::take(&mut *old.adopted_styles.borrow_mut());
        new.adopted_generation.set(old.adopted_generation.get());
        // An attribute change keeps a <style>'s sheet; new data in a Text
        // child ends its parent's.
        new.sheet_generation.set(old.sheet_generation.get());
        new.connection_generation.set(old.connection_generation.get());
        if old.tag_name().is_some_and(|tag| tag.eq_ignore_ascii_case("style"))
            && old.has_css_type() != new.has_css_type()
        {
            new.end_sheet();
        }
        if old.tag_name().is_some_and(|tag| tag.eq_ignore_ascii_case("link"))
            && old.get_attribute("disabled").is_some() != new.get_attribute("disabled").is_some()
        {
            new.end_sheet();
        }
        // A data write keeps the node's document.
        new.owner.set(old.owner.get());
        // DOM-NODE-TABLE: and its wrapper (made once; a later wrap takes the cache), so the sweep
        // still finds it in a detached tree (Pollux, #1561 R1).
        new.wrapped.set(old.wrapped.get());
        if let Some(p) = old.parent() {
            p.end_sheet();
        }

        let children = std::mem::take(&mut *old.children.borrow_mut());
        for child in &children {
            *child.parent.borrow_mut() = Some(Rc::downgrade(&new));
        }
        *new.children.borrow_mut() = children;

        let prev = old.prev_sibling.borrow_mut().take();
        let next = old.next_sibling.borrow_mut().take();
        if let Some(p) = prev.as_ref().and_then(|w| w.upgrade()) {
            *p.next_sibling.borrow_mut() = Some(Rc::downgrade(&new));
        }
        if let Some(n) = next.as_ref().and_then(|w| w.upgrade()) {
            *n.prev_sibling.borrow_mut() = Some(Rc::downgrade(&new));
        }
        *new.prev_sibling.borrow_mut() = prev;
        *new.next_sibling.borrow_mut() = next;

        let parent = old.parent.borrow_mut().take();
        if let Some(p) = parent.as_ref().and_then(|w| w.upgrade()) {
            for slot in p.children.borrow_mut().iter_mut() {
                if Rc::ptr_eq(slot, &old) {
                    *slot = new.clone();
                    break;
                }
            }
        }
        *new.parent.borrow_mut() = parent;
        shadow::move_link(&old, &new);

        self.table_insert(&new);
        // DOM-NODE-TABLE: the pin and the nursery follow the swap.
        if let Some(entry) = self.pinned.borrow_mut().get_mut(&id) {
            entry.0 = new.clone();
        }
        self.nursery.borrow_mut().push(new.clone());
        // The id table in O(1) (#1488): a write used to scan every entry. Only this node's old
        // and new id can name it.
        let old_key = old.get_attribute("id").filter(|v| !v.is_empty());
        let new_key = new.get_attribute("id").filter(|v| !v.is_empty());
        if old_key != new_key {
            if let Some(key) = old_key {
                let mut by_id = self.elements_by_id.borrow_mut();
                if by_id.get(key).and_then(Weak::upgrade).is_some_and(|n| n.id == id) {
                    by_id.remove(key);
                }
            }
        }
        if let Some(key) = new_key {
            // The same id: the entry that named the old data names the new. A missing or freed
            // entry is put back, as the scan's remove-then-insert did; another live element that
            // holds the id keeps it (first in wins).
            let mine = self.elements_by_id.borrow().get(key).and_then(Weak::upgrade).is_some_and(|n| n.id == id);
            if mine {
                self.by_id_put(key, &new);
            } else {
                self.by_id_first(key, &new);
            }
        }
        // META-REFERRER-STICKY: a connected meta whose name or content changed sets the policy
        // again if it is now a valid one (an unrelated attribute write does nothing; an invalid
        // value keeps the policy that was set).
        let changed = |n: &str| old.get_attribute(n) != new.get_attribute(n);
        if changed("name") || changed("content") {
            if let Some(token) = meta_referrer_token(&new) {
                if new.document_node().is_some_and(|d| Rc::ptr_eq(&d, &self.root)) {
                    self.root.set_meta_referrer(token);
                }
            }
        }
        Some(new)
    }

    /// Parse `html` as the contents of a `context` element (the HTML
    /// fragment parsing algorithm behind `innerHTML`) and adopt the result
    /// into this document. Returns the top-level nodes in order, detached
    /// and with fresh NodeIds; ids in the fragment join the id table.
    pub fn parse_fragment(&self, html: &str, context: &str) -> Result<Vec<Rc<Node>>, DomError> {
        self.parse_fragment_in(html, context, true, false)
    }

    /// `parse_fragment` for a context element that may be foreign:
    /// `html_context` is false for an SVG or MathML context element, and
    /// `svg_context` is true when the fragment's top level is SVG content
    /// (`Node::holds_svg_content` of the context element).
    pub fn parse_fragment_in(
        &self,
        html: &str,
        context: &str,
        html_context: bool,
        svg_context: bool,
    ) -> Result<Vec<Rc<Node>>, DomError> {
        self.parse_fragment_scripted(html, context, html_context, svg_context, self.scripting.get())
    }

    /// `parse_fragment_in` with the scripting flag given: off for a context
    /// element in a document whose scripts do not run (a `DOMParser`
    /// document, a template's contents) even when this one's do.
    pub fn parse_fragment_scripted(
        &self,
        html: &str,
        context: &str,
        html_context: bool,
        svg_context: bool,
        scripting: bool,
    ) -> Result<Vec<Rc<Node>>, DomError> {
        // HTML §13.4 step 4: a fragment whose context is a raw text element
        // starts the tokenizer in RAWTEXT or script data state, one in title
        // or textarea in RCDATA, and one in plaintext in PLAINTEXT. No tag is
        // recognised, so the whole string is one text node. A framework that
        // writes a script's code with `script.innerHTML = code` (Next.js's
        // script loader) otherwise loses everything from the first `i<n`
        // onward. noscript is RAWTEXT only with scripting on, which is always
        // so for an innerHTML set from script. The states are for HTML
        // elements only: an SVG title, script or style keeps the data state.
        let context_lower = context.to_ascii_lowercase();
        let verbatim = match context_lower.as_str() {
            _ if !html_context => None,
            "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext" => Some(html.to_string()),
            "noscript" if scripting => Some(html.to_string()),
            "title" | "textarea" => Some(rustkit_html::entities::decode(html)),
            _ => None,
        };
        if let Some(text) = verbatim {
            if text.is_empty() {
                return Ok(Vec::new());
            }
            return Ok(vec![self.create_node(NodeType::Text(text))]);
        }
        let mut sink = DocumentSink::new();
        sink.svg_fragment = svg_context;
        let sink = rustkit_html::parse_fragment_scripted(html, sink, context, scripting)
            .map_err(|e| DomError::ParseError(e.to_string()))?;
        Ok(sink
            .doc
            .root
            .children()
            .iter()
            .map(|n| self.adopt_subtree(n))
            .collect())
    }

    /// Copy `node` and its descendants (from another Document) into this
    /// one as a detached subtree.
    fn adopt_subtree(&self, node: &Rc<Node>) -> Rc<Node> {
        let copy = self.create_node(node.node_type.clone());
        if let Some(value) = copy.get_attribute("id").filter(|v| !v.is_empty()) {
            self.by_id_first(value, &copy);
        }
        for child in node.children() {
            copy.append_child(self.adopt_subtree(&child));
        }
        copy
    }

    /// The document's title as `document.title` reads it (HTML §3.1.3):
    /// the text children of the first HTML `<title>` in tree order, with
    /// ASCII whitespace stripped and collapsed. `None` when the document
    /// has no such element.
    pub fn title(&self) -> Option<String> {
        fn first_title(node: &Rc<Node>) -> Option<Rc<Node>> {
            if node.is_title_element() {
                return Some(Rc::clone(node));
            }
            let mut i = 0;
            while let Some(child) = node.children.borrow().get(i).cloned() {
                if let Some(found) = first_title(&child) {
                    return Some(found);
                }
                i += 1;
            }
            None
        }
        let title = first_title(&self.root)?;
        let mut text = String::new();
        for child in title.children.borrow().iter() {
            if let NodeType::Text(data) = &child.node_type {
                text.push_str(data);
            }
        }
        const ASCII_WHITESPACE: [char; 5] = ['\t', '\n', '\u{c}', '\r', ' '];
        Some(text.split(ASCII_WHITESPACE).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" "))
    }

    /// Traverse all nodes depth-first.
    pub fn traverse<F>(&self, mut callback: F)
    where
        F: FnMut(&Rc<Node>),
    {
        self.traverse_node(&self.root, &mut callback);
    }

    #[allow(clippy::only_used_in_recursion)]
    fn traverse_node<F>(&self, node: &Rc<Node>, callback: &mut F)
    where
        F: FnMut(&Rc<Node>),
    {
        callback(node);
        // By index with a short borrow each: `children()` cloned the
        // vector at every node of the walk, and a callback may still edit
        // the tree without hitting a held borrow.
        let mut i = 0;
        while let Some(child) = node.children.borrow().get(i).cloned() {
            self.traverse_node(&child, callback);
            i += 1;
        }
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

/// Query selector support (basic).
pub struct QuerySelector;

impl QuerySelector {
    /// Select elements matching a simple selector.
    /// Supports: tag, #id, .class
    pub fn select(doc: &Document, selector: &str) -> Vec<Rc<Node>> {
        let selector = selector.trim();

        if let Some(id) = selector.strip_prefix('#') {
            // ID selector
            doc.get_element_by_id(id).into_iter().collect()
        } else if let Some(class) = selector.strip_prefix('.') {
            // Class selector
            doc.get_elements_by_class_name(class)
        } else {
            // Tag selector
            doc.get_elements_by_tag_name(selector)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The document's title is what `document.title` reads (HTML §3.1.3):
    /// the first HTML `<title>` in tree order, its own text, ASCII
    /// whitespace stripped and collapsed.
    #[test]
    fn the_title_is_the_first_html_title_elements_collapsed_text() {
        let title = |html: &str| Document::parse_html(html).unwrap().title();
        assert_eq!(title("<title>  a \n\t b  </title>"), Some("a b".to_string()));
        assert_eq!(title("<p>none</p>"), None);
        assert_eq!(title("<title></title>"), Some(String::new()));
        assert_eq!(title("<body><svg><title>drawing</title></svg><p>x</p>"), None, "an SVG title is not the document's");
        assert_eq!(
            title("<head></head><body><svg><title>drawing</title></svg><title>in body</title>"),
            Some("in body".to_string()),
            "a title outside the head counts"
        );
        assert_eq!(title("<title>\u{a0}kept\u{a0}</title>"), Some("\u{a0}kept\u{a0}".to_string()), "only ASCII whitespace is stripped");
    }

    #[test]
    fn test_parse_simple_html() {
        let html = r#"<!DOCTYPE html>
<html>
<head><title>Test</title></head>
<body><p id="main">Hello, world!</p></body>
</html>"#;

        let doc = Document::parse_html(html).unwrap();

        // Check structure
        assert!(doc.document_element().is_some());
        assert!(doc.head().is_some());
        assert!(doc.body().is_some());

        // Check title
        assert_eq!(doc.title(), Some("Test".to_string()));

        // Check ID lookup
        let main = doc.get_element_by_id("main").unwrap();
        assert_eq!(main.tag_name(), Some("p"));
        assert_eq!(main.text_content(), "Hello, world!");
    }

    /// HTML §13.2.6.4.7 "in body", start tags `body` and `html`: a second
    /// one adds the attributes the existing element lacks (first wins) and
    /// creates nothing. S11: gmail's nested body kept the UA 8px margin.
    #[test]
    fn a_second_body_or_html_start_tag_merges_attributes() {
        let doc = Document::parse_html(
            "<html class=h><body class=a><html lang=en class=no><body class=b id=x>hello</body></html>",
        )
        .unwrap();
        let bodies = doc.get_elements_by_tag_name("body");
        assert_eq!(bodies.len(), 1);
        let body = doc.body().unwrap();
        assert_eq!(body.get_attribute("class"), Some("a"));
        assert_eq!(body.get_attribute("id"), Some("x"));
        assert_eq!(body.text_content(), "hello");
        assert_eq!(doc.get_element_by_id("x").map(|n| n.id), Some(body.id));
        assert_eq!(doc.get_elements_by_tag_name("html").len(), 1);
        let html = doc.document_element().unwrap();
        assert_eq!(html.get_attribute("class"), Some("h"));
        assert_eq!(html.get_attribute("lang"), Some("en"));
    }

    /// HTML §3.1.3 "the body element": the first child of the html element
    /// that is a body OR a frameset element. A frameset document's body
    /// element is its frameset.
    #[test]
    fn body_of_a_frameset_document_is_the_frameset() {
        let doc = Document::parse_html(
            "<!DOCTYPE html><html><head><title>f</title></head><frameset cols='*'><frame src='a'></frameset></html>",
        )
        .unwrap();
        let body = doc.body().expect("a frameset document's body element is its frameset");
        assert_eq!(body.tag_name(), Some("frameset"));
        assert_eq!(body.parent().and_then(|p| p.tag_name().map(str::to_string)), Some("html".to_string()));
        assert_eq!(doc.head().map(|h| h.tag_name() == Some("head")), Some(true));
    }

    #[test]
    fn resource_tag_queries_follow_removal_and_reinsertion() {
        let doc = Document::parse_html("<body><img id=a><img id=b></body>").unwrap();
        let images = || doc.get_elements_by_tag_name("img");
        let nodes = images();
        let parent = nodes[0].parent().unwrap();
        assert_eq!(images().len(), 2);
        nodes[0].remove_from_parent();
        assert_eq!(images()[0].id, nodes[1].id);
        nodes[1].remove_from_parent();
        assert!(images().is_empty());
        parent.append_child(nodes[1].clone());
        parent.append_child(nodes[0].clone());
        assert_eq!(images()[1].id, nodes[0].id);
    }

    #[test]
    fn test_get_elements_by_tag_name_document_order() {
        // Regression: HashMap-backed lookup returned styles in random order
        // per process, which randomized the CSS cascade (rule order breaks
        // specificity ties). Order must be document order, deterministically.
        let html = r#"<html>
<head>
    <style>/*first*/</style>
    <style>/*second*/</style>
</head>
<body>
    <style>/*third*/</style>
    <p class="x">a</p>
    <p class="x">b</p>
</body>
</html>"#;

        for _ in 0..8 {
            let doc = Document::parse_html(html).unwrap();
            let styles = doc.get_elements_by_tag_name("style");
            let contents: Vec<String> = styles
                .iter()
                .map(|s| s.text_content().trim().to_string())
                .collect();
            assert_eq!(contents, vec!["/*first*/", "/*second*/", "/*third*/"]);

            let ps = doc.get_elements_by_class_name("x");
            let texts: Vec<String> = ps.iter().map(|p| p.text_content()).collect();
            assert_eq!(texts, vec!["a", "b"]);
        }
    }

    #[test]
    fn test_query_selector() {
        let html = r#"<html>
<body>
    <div class="container">
        <p id="first">First</p>
        <p class="highlight">Second</p>
        <span class="highlight">Third</span>
    </div>
</body>
</html>"#;

        let doc = Document::parse_html(html).unwrap();

        // ID selector
        let by_id = QuerySelector::select(&doc, "#first");
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0].text_content(), "First");

        // Class selector
        let by_class = QuerySelector::select(&doc, ".highlight");
        assert_eq!(by_class.len(), 2);

        // Tag selector
        let by_tag = QuerySelector::select(&doc, "p");
        assert_eq!(by_tag.len(), 2);
    }

    #[test]
    fn test_traversal() {
        let html = "<html><head></head><body><div><p>Text</p></div></body></html>";
        let doc = Document::parse_html(html).unwrap();

        let mut count = 0;
        doc.traverse(|_| count += 1);
        assert!(count > 0);
    }

    #[test]
    fn test_node_relationships() {
        let html = "<html><body><p>A</p><p>B</p><p>C</p></body></html>";
        let doc = Document::parse_html(html).unwrap();

        let body = doc.body().unwrap();
        let paragraphs: Vec<_> = body
            .children()
            .into_iter()
            .filter(|n| n.is_element())
            .collect();

        assert_eq!(paragraphs.len(), 3);

        // Check sibling relationships
        let first = &paragraphs[0];
        let second = &paragraphs[1];
        let _third = &paragraphs[2];

        assert!(
            first.previous_sibling().is_none() || !first.previous_sibling().unwrap().is_element()
        );
        assert_eq!(
            second
                .previous_sibling()
                .map(|n| n.text_content().trim().to_string()),
            Some("A".to_string())
        );
    }

    #[test]
    fn test_void_elements_not_on_stack() {
        // CRITICAL: Void elements like <meta>, <br>, <img> must not stay on the stack
        // or they will corrupt the DOM tree
        let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>Test</title>
</head>
<body>
<p id="test">Hello</p>
</body>
</html>"#;

        let doc = Document::parse_html(html).unwrap();

        assert!(doc.document_element().is_some(), "should have html");
        assert!(doc.head().is_some(), "should have head");
        assert!(doc.body().is_some(), "should have body - void elements must not corrupt DOM");

        let body = doc.body().unwrap();
        let p = body
            .children()
            .into_iter()
            .find(|n| n.tag_name() == Some("p"));
        assert!(p.is_some(), "should have p in body");
    }

    #[test]
    fn test_large_style_block() {
        // Large CSS block like chrome.html has
        let css = ".a{color:red;} ".repeat(1000);
        let html = format!(
            r#"<!DOCTYPE html>
<html>
<head>
<style>{}</style>
</head>
<body>
<p id="test">Hello</p>
</body>
</html>"#,
            css
        );

        let doc = Document::parse_html(&html).unwrap();

        assert!(doc.document_element().is_some(), "should have html");
        assert!(doc.head().is_some(), "should have head");
        assert!(doc.body().is_some(), "should have body");

        let body = doc.body().unwrap();
        let p = body
            .children()
            .into_iter()
            .find(|n| n.tag_name() == Some("p"));
        assert!(p.is_some(), "should have p in body");
    }

    #[test]
    fn test_meta_and_title() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
<meta charset="UTF-8">
<title>Test</title>
</head>
<body>
<p>Hello</p>
</body>
</html>"#;

        let doc = Document::parse_html(html).unwrap();

        assert!(doc.body().is_some(), "should have body with meta and title");
    }
}

// ── ported from hiwave-windows: parser robustness pins (the shell's
//    chrome.html, ~100KB <style> blocks, <meta>/charset/title-only heads). ──
#[cfg(test)]
mod windows_parser_pins {
    use super::*;


    #[test]
    fn test_chrome_html() {
        // Read the actual chrome.html file
        let html = include_str!("../../hiwave-app/src/ui/chrome.html");
        
        eprintln!("chrome.html length: {}", html.len());
        
        let doc = Document::parse_html(html).unwrap();
        
        // Debug: print structure
        eprintln!("root children: {}", doc.root().children().len());
        for (i, child) in doc.root().children().iter().enumerate() {
            if let Some(tag) = child.tag_name() {
                eprintln!("  root child {}: {}", i, tag);
            } else if let NodeType::DocumentType { name, .. } = &child.node_type {
                eprintln!("  root child {}: doctype:{}", i, name);
            }
        }
        
        if let Some(html_elem) = doc.document_element() {
            eprintln!("html children count: {}", html_elem.children().len());
            for (i, child) in html_elem.children().iter().take(5).enumerate() {
                eprintln!("  html child {}: {:?}", i, child.tag_name());
            }
        }
        
        assert!(doc.document_element().is_some(), "should have html");
        assert!(doc.head().is_some(), "should have head");
        assert!(doc.body().is_some(), "chrome.html should have body - this is the actual issue!");
    }

    #[test]
    fn test_very_large_style_block() {
        // 103KB of CSS like chrome.html
        let css = ".a{color:red;} ".repeat(6900);  // ~103KB
        let html = format!(
            r#"<!DOCTYPE html>
<html>
<head>
<style>{}</style>
</head>
<body>
<p id="test">Hello</p>
</body>
</html>"#,
            css
        );
        
        eprintln!("HTML length: {}", html.len());
        
        let doc = Document::parse_html(&html).unwrap();
        
        if let Some(html_elem) = doc.document_element() {
            eprintln!("html children count: {}", html_elem.children().len());
            for (i, child) in html_elem.children().iter().take(5).enumerate() {
                eprintln!("  html child {}: {:?}", i, child.tag_name());
            }
        }
        
        assert!(doc.body().is_some(), "should have body with 103KB style block");
    }

    #[test]
    fn test_chrome_html_with_meta() {
        // Exact structure like chrome.html
        let css = ".a{color:red;} ".repeat(6900);  // ~103KB
        let html = format!(
            r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>HiWave</title>
    <style>
        {}</style>
</head>
<body>
<p id="test">Hello</p>
</body>
</html>"#,
            css
        );
        
        eprintln!("HTML length: {}", html.len());
        
        let doc = Document::parse_html(&html).unwrap();
        
        if let Some(html_elem) = doc.document_element() {
            eprintln!("html children count: {}", html_elem.children().len());
            for (i, child) in html_elem.children().iter().take(5).enumerate() {
                eprintln!("  html child {}: {:?}", i, child.tag_name());
            }
        }
        
        assert!(doc.body().is_some(), "should have body with meta tags and style block");
    }

    #[test]
    fn test_with_charset_meta() {
        let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <style>.a{color:red;}</style>
</head>
<body>
<p>Test</p>
</body>
</html>"#;
        
        let doc = Document::parse_html(html).unwrap();
        
        if let Some(html_elem) = doc.document_element() {
            eprintln!("html children count: {}", html_elem.children().len());
            for (i, child) in html_elem.children().iter().take(5).enumerate() {
                eprintln!("  html child {}: {:?}", i, child.tag_name());
            }
        }
        
        assert!(doc.body().is_some(), "should have body with charset meta");
    }

    #[test]
    fn test_title_only() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
<title>Test</title>
</head>
<body>
<p>Hello</p>
</body>
</html>"#;
        
        let doc = Document::parse_html(html).unwrap();
        
        if let Some(html_elem) = doc.document_element() {
            eprintln!("html children count: {}", html_elem.children().len());
            for (i, child) in html_elem.children().iter().enumerate() {
                eprintln!("  html child {}: {:?}", i, child.tag_name());
            }
        }
        
        assert!(doc.body().is_some(), "should have body with title");
    }
}

#[cfg(test)]
thread_local! {
    /// #1488: how many id-table entries data writes visited (`Document::replace_node_data`).
    static BY_ID_VISITS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
mod form_encoding_tests;
#[cfg(test)]
mod form_generation_tests;
#[cfg(test)]
mod meta_referrer_tests;
#[cfg(test)]
mod svg_name_case_tests;
#[cfg(test)]
mod attr_cost_bench;

/// Script writes to a node's own data (js-ladder mutation surface).
#[cfg(test)]
mod node_write_tests {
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

    #[test]
    fn replacing_node_data_keeps_its_id_and_place_in_the_tree() {
        let doc = Document::parse_html(
            "<html><body><p>a</p><div id=d class=x><i>1</i><b>2</b></div><p>c</p></body></html>",
        )
        .unwrap();
        let old = doc.get_element_by_id("d").unwrap();
        let id = old.id;
        let (prev, next) = (old.previous_sibling().unwrap(), old.next_sibling().unwrap());
        let kids: Vec<NodeId> = old.children().iter().map(|c| c.id).collect();

        let new = doc
            .replace_node_data(id, element("div", &[("id", "d"), ("class", "y")]))
            .unwrap();

        assert_eq!(new.id, id);
        assert_eq!(new.get_attribute("class"), Some("y"));
        assert!(Rc::ptr_eq(&doc.get_node(id).unwrap(), &new));
        assert!(Rc::ptr_eq(&doc.get_element_by_id("d").unwrap(), &new));
        // Same place: parent, both siblings and every child point at the new node.
        let body = doc.body().unwrap();
        assert!(body.children().iter().any(|c| Rc::ptr_eq(c, &new)));
        assert!(!body.children().iter().any(|c| Rc::ptr_eq(c, &old)));
        assert!(Rc::ptr_eq(&prev.next_sibling().unwrap(), &new));
        assert!(Rc::ptr_eq(&next.previous_sibling().unwrap(), &new));
        assert_eq!(new.children().iter().map(|c| c.id).collect::<Vec<_>>(), kids);
        for child in new.children() {
            assert!(Rc::ptr_eq(&child.parent().unwrap(), &new));
        }
        assert_eq!(new.text_content(), "12");
        // The old Rc is left detached and empty.
        assert!(old.parent().is_none() && old.children().is_empty());
    }

    #[test]
    fn replacing_data_moves_the_id_table_entry() {
        let doc = Document::parse_html("<html><body><div id=a></div></body></html>").unwrap();
        let id = doc.get_element_by_id("a").unwrap().id;
        doc.replace_node_data(id, element("div", &[("id", "b")])).unwrap();
        assert!(doc.get_element_by_id("a").is_none());
        assert_eq!(doc.get_element_by_id("b").unwrap().id, id);
        doc.replace_node_data(id, element("div", &[])).unwrap();
        assert!(doc.get_element_by_id("b").is_none());
    }

    /// The element whose `class` is `class` (the parser indexes a repeated id last-in-wins, so the
    /// duplicate-id tests find their elements by class).
    fn by_class(doc: &Document, class: &str) -> Rc<Node> {
        let mut found = None;
        doc.traverse(|node| {
            if found.is_none() && node.get_attribute("class") == Some(class) {
                found = Some(node.clone());
            }
        });
        found.expect(class)
    }

    /// #1488: a data write keeps the id table right without visiting it. Develop scanned every entry
    /// on every write (27 us a write at 10,000 ids, `attr_cost_bench::data_write_cost`).
    #[test]
    fn a_data_write_visits_no_other_id_table_entry() {
        let mut page = String::from("<html><body><div id=t></div><div class=n></div>");
        for i in 0..1_000 {
            page.push_str(&format!("<p id=p{i}>x</p>"));
        }
        let doc = Document::parse_html(&(page + "</body></html>")).unwrap();
        let t = doc.get_element_by_id("t").unwrap().id;
        let n = doc.get_element_by_id("p0").unwrap().parent().unwrap().children()[1].id;
        BY_ID_VISITS.with(|v| v.set(0));
        for k in 0..100 {
            let class = if k % 2 == 0 { "a" } else { "b" };
            doc.replace_node_data(t, element("div", &[("id", "t"), ("class", class)])).unwrap();
            doc.replace_node_data(n, element("div", &[("class", class)])).unwrap();
        }
        let visits = BY_ID_VISITS.with(|v| v.get());
        // Inserts now count toward an amortised prune of freed entries, one pass over the table at
        // most here; develop visited every entry on every write (200,200).
        let entries = doc.elements_by_id.borrow().len() as u64;
        assert!(visits <= entries, "200 writes visited {visits} id-table entries; the table has {entries}");
        assert_eq!(doc.get_element_by_id("t").unwrap().id, t);
    }

    /// #1488 (Prometheus's nit on the first version): A and B share an id; A's id moves away, so
    /// the entry goes; a later write to B (keeping the id) puts B in the table, as the scan did.
    #[test]
    fn a_write_to_the_other_holder_of_a_freed_id_puts_it_back() {
        let doc = Document::parse_html("<html><body><div id=x class=a></div><div id=x class=b></div></body></html>").unwrap();
        let (a, b) = (by_class(&doc, "a"), by_class(&doc, "b"));
        doc.replace_node_data(a.id, element("div", &[("id", "y"), ("class", "a")])).unwrap();
        assert_eq!(doc.get_element_by_id("y").unwrap().id, a.id);
        doc.replace_node_data(b.id, element("div", &[("id", "x"), ("class", "c")])).unwrap();
        let found = doc.get_element_by_id("x").expect("x names B after B's write");
        assert_eq!(found.id, b.id);
        assert_eq!(found.get_attribute("class"), Some("c"));
    }

    /// #1488: a write that keeps the id points the table at the new data; a write to the other
    /// holder of an id leaves the holder in the table.
    #[test]
    fn a_same_id_write_keeps_the_first_holder() {
        let doc = Document::parse_html("<html><body><div id=x class=a></div><div id=x class=b></div></body></html>").unwrap();
        let (a, b) = (by_class(&doc, "a"), by_class(&doc, "b"));
        let held = doc.get_element_by_id("x").unwrap().id;
        let other = if held == a.id { b.id } else { a.id };
        let new_held = doc.replace_node_data(held, element("div", &[("id", "x"), ("class", "h")])).unwrap();
        assert!(Rc::ptr_eq(&doc.get_element_by_id("x").unwrap(), &new_held));
        doc.replace_node_data(other, element("div", &[("id", "x"), ("class", "o")])).unwrap();
        assert!(Rc::ptr_eq(&doc.get_element_by_id("x").unwrap(), &new_held), "the holder keeps the id");
    }

    /// #1488: entries of freed elements do not pile up in the id table once writes no longer scan
    /// it: 2,000 fragments with ids are made and dropped, then elements are given new ids.
    #[test]
    fn freed_elements_leave_the_id_table() {
        let doc = Document::parse_html("<html><body><div id=t></div></body></html>").unwrap();
        for i in 0..2_000 {
            drop(doc.parse_fragment(&format!("<p id=f{i}>x</p>"), "div").unwrap());
        }
        // The turn ends: what the nursery held and nothing else holds is freed (DOM-NODE-TABLE).
        doc.clear_nursery();
        let t = doc.get_element_by_id("t").unwrap().id;
        for i in 0..3_000 {
            doc.replace_node_data(t, element("div", &[("id", &format!("t{i}"))])).unwrap();
        }
        let kept = doc.elements_by_id.borrow().len();
        assert!(kept < 1_100, "{kept} id-table entries kept after the fragments were freed");
        assert_eq!(doc.get_element_by_id("t2999").unwrap().id, t);
    }

    /// #1488 (Prometheus's delta R1, blocking): markup churn alone, `innerHTML` of id'd elements
    /// replaced round after round, with data writes that carry no id, keeps the id table bounded.
    /// The tree builder's inserts count toward the prune, as a data write's do; develop dropped
    /// freed entries on every data write.
    #[test]
    fn markup_churn_with_no_id_writes_keeps_the_id_table_bounded() {
        let doc = Document::parse_html("<html><body><div class=n></div></body></html>").unwrap();
        let n = by_class(&doc, "n").id;
        for round in 0..60 {
            let mut html = String::new();
            for i in 0..100 {
                html.push_str(&format!("<p id=r{round}i{i}>x</p>"));
            }
            drop(doc.parse_fragment(&html, "div").unwrap());
            doc.clear_nursery();
            let class = if round % 2 == 0 { "a" } else { "b" };
            doc.replace_node_data(n, element("div", &[("class", class)])).unwrap();
        }
        let kept = doc.elements_by_id.borrow().len();
        assert!(kept <= 2_100, "{kept} id-table entries after 6,000 freed id'd elements");
    }

    #[test]
    fn replacing_text_data_changes_the_parents_text() {
        let doc = Document::parse_html("<html><body><p id=p>old</p></body></html>").unwrap();
        let p = doc.get_element_by_id("p").unwrap();
        let text = p.first_child().unwrap();
        doc.replace_node_data(text.id, NodeType::Text("new".into())).unwrap();
        assert_eq!(p.text_content(), "new");
    }

    #[test]
    fn the_root_and_unknown_ids_are_not_replaced() {
        let doc = Document::parse_html("<html><body></body></html>").unwrap();
        assert!(doc.replace_node_data(doc.root().id, NodeType::Document).is_none());
        assert!(doc.replace_node_data(NodeId::new(99_999), NodeType::Text(String::new())).is_none());
    }

    #[test]
    fn created_nodes_get_fresh_ids_and_can_be_inserted() {
        let doc = Document::parse_html("<html><body><p>x</p></body></html>").unwrap();
        let mut max = 0;
        doc.traverse(|n| max = max.max(n.id.raw()));
        let span = doc.create_node(element("span", &[]));
        let text = doc.create_node(NodeType::Text("hi".into()));
        assert!(span.id.raw() > max && text.id.raw() > span.id.raw());
        assert!(span.parent().is_none());
        assert!(Rc::ptr_eq(&doc.get_node(span.id).unwrap(), &span));
        span.append_child(text);
        doc.body().unwrap().append_child(span);
        assert_eq!(doc.body().unwrap().text_content(), "xhi");
    }

    /// CH2.E17 / #964: `sheet.disabled` is keyed by [`Node::sheet_generation`].
    /// A child rewrite or a connection move ends that sheet, so the flag dies.
    #[test]
    fn a_disabled_flag_dies_when_sheet_generation_moves() {
        let doc = Document::parse_html(
            "<html><head><style id=s>p{}</style></head><body></body></html>",
        )
        .unwrap();
        let style = doc.get_element_by_id("s").unwrap();
        assert!(!doc.style_sheet_disabled(&style));
        doc.set_style_sheet_disabled(&style, true);
        assert!(doc.style_sheet_disabled(&style));

        // CSSOM text rewrite bumps sheet_generation (append_child → end_sheet).
        let before = style.sheet_generation();
        style.append_child(doc.create_node(NodeType::Text("q{}".into())));
        assert_ne!(style.sheet_generation(), before);
        assert!(
            !doc.style_sheet_disabled(&style),
            "a new sheet starts enabled"
        );

        // Re-disable, then move the element: connection_generation also ends it.
        doc.set_style_sheet_disabled(&style, true);
        assert!(doc.style_sheet_disabled(&style));
        let head = doc.head().unwrap();
        style.remove_from_parent();
        head.append_child(style.clone());
        assert!(
            !doc.style_sheet_disabled(&style),
            "a moved style's sheet is a new, enabled sheet"
        );
    }

    #[test]
    fn replacing_data_keeps_the_nodes_listeners() {
        let doc = Document::parse_html("<html><body><a id=a>x</a></body></html>").unwrap();
        let old = doc.get_element_by_id("a").unwrap();
        old.event_target.add_event_listener(
            "click",
            Box::new(|_| {}),
            AddEventListenerOptions::default(),
        );
        let new = doc
            .replace_node_data(old.id, element("a", &[("id", "a"), ("href", "#")]))
            .unwrap();
        assert!(new.event_target.has_listeners("click"));
        assert!(!old.event_target.has_listeners("click"));
    }

    fn shape(node: &Rc<Node>) -> String {
        match &node.node_type {
            NodeType::Element { tag_name, .. } => format!(
                "{}({})",
                tag_name,
                node.children().iter().map(shape).collect::<Vec<_>>().join(",")
            ),
            NodeType::Text(t) => format!("'{}'", t),
            NodeType::Comment(c) => format!("!{}", c),
            _ => "?".to_string(),
        }
    }

    /// An `<option>` start tag closes an open option, and an `<optgroup>` an open
    /// option or optgroup (HTML "in body", the select parser Chrome 148 has):
    /// Chrome for Testing 148.0.7778.216, `--dump-dom` of each body. They used to
    /// nest, so `<option>A<option>B` was one option labelled "AB" and a form
    /// submitted A for a selected B (NAV-FORMS). Runs in `cargo test -p rustkit-dom`.
    #[test]
    fn an_option_closes_the_open_option() {
        for (body, chrome) in [
            ("<select><option>A<option>B</select>", "select(option('A'),option('B'))"),
            (
                "<select><option>A<optgroup label=g><option>B<optgroup label=h><option>C</select>",
                "select(option('A'),optgroup(option('B')),optgroup(option('C')))",
            ),
            // Not through an open <b>: Chrome nests B in it.
            ("<select><option><b>A<option>B</select>", "select(option(b('A',option('B'))))"),
            ("<div><option>A<option>B</div>", "div(option('A'),option('B'))"),
            ("<datalist><option>A<option>B</datalist>", "datalist(option('A'),option('B'))"),
            ("<select><option>A</option><option>B</option></select>", "select(option('A'),option('B'))"),
        ] {
            let doc = Document::parse_html(&format!("<!doctype html><body>{body}")).unwrap();
            let body_node = doc.body().expect("body");
            assert_eq!(shape(&body_node.children()[0]), chrome, "{body}");
        }
    }

    #[test]
    fn a_fragment_parses_as_detached_nodes_of_this_document() {
        let doc = Document::parse_html("<html><body><p>x</p></body></html>").unwrap();
        let mut max = 0;
        doc.traverse(|n| max = max.max(n.id.raw()));
        let nodes = doc
            .parse_fragment("a<b id=n class=k>b<i>c</i></b><!--d--><br>e", "div")
            .unwrap();
        let shapes: Vec<String> = nodes.iter().map(shape).collect();
        assert_eq!(shapes, ["'a'", "b('b',i('c'))", "!d", "br()", "'e'"]);
        for n in &nodes {
            assert!(n.parent().is_none());
            assert!(n.id.raw() > max);
            assert!(Rc::ptr_eq(&doc.get_node(n.id).unwrap(), n));
        }
        assert_eq!(nodes[1].get_attribute("class"), Some("k"));
        assert!(Rc::ptr_eq(&doc.get_element_by_id("n").unwrap(), &nodes[1]));
    }

    #[test]
    fn a_fragment_does_not_imply_html_or_body() {
        let doc = Document::parse_html("<html><body></body></html>").unwrap();
        let nodes = doc.parse_fragment("<li>1</li><li>2</li>", "ul").unwrap();
        let shapes: Vec<String> = nodes.iter().map(shape).collect();
        assert_eq!(shapes, ["li('1')", "li('2')"]);
        assert!(doc.parse_fragment("", "div").unwrap().is_empty());
    }
}
