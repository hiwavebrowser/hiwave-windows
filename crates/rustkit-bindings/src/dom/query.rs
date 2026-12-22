use rustkit_dom::{Document, Node};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The elements under `node` a query asks the matcher about, in document
/// order, into `out`: all of them while `inside`, else only those under an
/// element whose id is `anchor`. With `first`, stops at the first match and
/// answers true.
pub(super) fn query_walk(
    node: &Rc<Node>,
    anchor: Option<&str>,
    inside: bool,
    first: bool,
    test: &dyn Fn(&Rc<Node>) -> bool,
    out: &mut Vec<Rc<Node>>,
) -> bool {
    for child in node.children() {
        let element = child.is_element();
        if element && inside && test(&child) {
            out.push(child.clone());
            if first {
                return true;
            }
        }
        let child_inside = inside || (element && anchor.is_some_and(|id| has_id_like(&child, id)));
        if query_walk(&child, anchor, child_inside, first, test, out) {
            return true;
        }
    }
    false
}

/// The id a selector is anchored to: `#id` then a descendant or child
/// combinator (`#a p`, `#a > p .b`), so every match is under an element
/// with that id. None for anything else: a list, a sibling combinator after
/// the id, a compound with more than the id (`#a.b p`), an escape in it.
pub(super) fn query_id_anchor(selector: &str) -> Option<&str> {
    let s = selector.trim();
    if s.contains(',') {
        return None;
    }
    let rest = s.strip_prefix('#')?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(rest.len());
    let (id, after) = rest.split_at(end);
    if id.is_empty() || id.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let combinator = after.trim_start();
    if combinator.is_empty() || after.len() == combinator.len() && !combinator.starts_with('>') {
        return None;
    }
    (!combinator.starts_with(['+', '~', '|'])).then_some(id)
}

/// Does `node`'s id equal `id`, ignoring ASCII case? A superset of what
/// matches (quirks-mode documents compare ids that way): the matcher still
/// decides each element.
pub(super) fn has_id_like(node: &Rc<Node>, id: &str) -> bool {
    node.get_attribute("id").is_some_and(|v| v.eq_ignore_ascii_case(id))
}

/// Is `node` in `document`'s tree? Removed nodes stay in the Document's
/// node table (their wrappers keep working), so tables that predate the
/// removal, like the id index, need this check.
pub(super) fn is_connected(node: &Rc<Node>, document: &Document) -> bool {
    let root = document.root().id;
    let mut current = Some(node.clone());
    while let Some(n) = current {
        if n.id == root {
            return true;
        }
        current = n.parent();
    }
    false
}

/// The first element in tree order whose id is `id`.
pub(super) fn first_with_id(document: &Document, id: &str) -> Option<Rc<Node>> {
    let mut found = None;
    document.traverse(|n| {
        if found.is_none() && n.get_attribute("id") == Some(id) {
            found = Some(n.clone());
        }
    });
    found
}

/// A document's named-access index: each id, and each name on an embed/form/img/object, to its
/// elements in tree order; `true` where an iframe/frame carries the name (and no id says it).
type NamedIndex = HashMap<String, (Vec<std::rc::Weak<Node>>, bool)>;

thread_local! {
    /// How many times named access on the Window walked a whole document (WINDOW-NAMED-INDEX).
    static NAMED_WALKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The last index built: for which document, at which DOM mutation generation. Weak nodes, so
    /// it keeps no node (and no document) alive.
    static NAMED_INDEX: RefCell<Option<(usize, u64, NamedIndex)>> = const { RefCell::new(None) };
}

/// Named access on the Window object (HTML §7.2.2.3): the elements whose id is `name`, or whose
/// name is `name` on an embed, form, img or object, in tree order, and whether an iframe/frame
/// carries the name. WINDOW-NAMED-INDEX: answered from an index of the whole document built in
/// one walk and kept until any DOM tree on this thread changes (`mutation_generation`), so a page
/// that reads missing globals (or the engine's own dispatch, before STRESS-SPEED's fix) no longer
/// walks the document per read. The answers are the walk's: same matches, same order.
pub(super) fn named_lookup(document: &Document, name: &str) -> (Vec<Rc<Node>>, bool) {
    let key = (document as *const Document as usize, rustkit_dom::mutation_generation());
    NAMED_INDEX.with(|cell| {
        let mut slot = cell.borrow_mut();
        if !matches!(&*slot, Some((p, g, _)) if (*p, *g) == key) {
            NAMED_WALKS.with(|w| w.set(w.get() + 1));
            let mut index = NamedIndex::new();
            document.traverse(|n| {
                let Some(tag) = n.tag_name() else { return };
                let is = |names: &[&str]| names.iter().any(|k| tag.eq_ignore_ascii_case(k));
                let id = n.get_attribute("id").filter(|v| !v.is_empty());
                if let Some(id) = id {
                    index.entry(id.to_string()).or_default().0.push(Rc::downgrade(n));
                }
                if let Some(nm) = n.get_attribute("name").filter(|v| !v.is_empty() && Some(*v) != id) {
                    if is(&["embed", "form", "img", "object"]) {
                        index.entry(nm.to_string()).or_default().0.push(Rc::downgrade(n));
                    } else if is(&["iframe", "frame"]) {
                        index.entry(nm.to_string()).or_default().1 = true;
                    }
                }
            });
            *slot = Some((key.0, key.1, index));
        }
        match slot.as_ref().and_then(|(_, _, index)| index.get(name)) {
            Some((nodes, frame)) => (nodes.iter().filter_map(std::rc::Weak::upgrade).collect(), *frame),
            None => (Vec::new(), false),
        }
    })
}

/// This thread's count of named-access document walks (a test's count).
#[cfg(test)]
pub(crate) fn named_walks() -> u64 {
    NAMED_WALKS.with(|w| w.get())
}
