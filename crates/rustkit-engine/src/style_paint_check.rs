//! STYLE-PAINT-CHECK: whether an inline style write moves a box, the engine's half. The
//! bindings classify each changed property (`rustkit_bindings::paint_property_reads`); a custom
//! property reads as its uses do, and only the engine sees the sheets: [`VarUses`] notes, for
//! each custom property, what the properties whose values use it read, and
//! [`custom_property_reads`] answers for a write on one element, from the document's sheets
//! (noted when the rule index is built) and from what can reach the element's subtree (its
//! inline styles and the shadow trees under, around and above it).
//!
//! Erring toward "moves a box" everywhere: a use in any property the table does not know, a
//! name anywhere but in `var()` or its own declaration (an `@container style()` query, an
//! `@property` rule, a comment), and names compared without ASCII case.

use rustkit_dom::{Node, NodeType};
use std::collections::HashMap;
use std::rc::Rc;

/// A use that may move a box.
const MOVES: u8 = 0x80;

/// What the uses of each custom property read (see the module docs).
#[derive(Default, Debug, Clone, PartialEq)]
pub(crate) struct VarUses {
    /// Lowercased name (`--x`) -> the union of the read bits of the properties whose values use
    /// `var(--x)`; [`MOVES`] when one may move a box.
    reads: HashMap<String, u8>,
    /// Lowercased name -> the custom properties whose values use it (`--b: var(--a)`): `--a`
    /// reads as `--b`'s uses too.
    feeds: HashMap<String, Vec<String>>,
}

impl VarUses {
    /// One declaration, parsed: `property: value`.
    pub(crate) fn note_declaration(&mut self, property: &str, value: &str) {
        if !value.contains("--") {
            return;
        }
        let property = property.trim().to_ascii_lowercase();
        for (name, in_var, nested) in custom_names(value) {
            if !in_var {
                self.add(&name, MOVES);
            } else if property.starts_with("--") {
                self.feeds.entry(name).or_default().push(property.clone());
            } else {
                self.add(&name, use_reads(&property, nested));
            }
        }
    }

    /// A prelude (`@container`, `@media`): any custom property it names may move a box.
    pub(crate) fn note_prelude(&mut self, prelude: &str) {
        for (name, _, _) in custom_names(prelude) {
            self.add(&name, MOVES);
        }
    }

    /// CSS text, unparsed: a sheet, or an inline style's declarations. Each `var(--x)` is used by
    /// the declaration it sits in (back to the last `;`, `{` or `}`); a custom property's own
    /// declaration (`--x:` at a declaration's start) is no use; any other mention may move a box.
    pub(crate) fn note_text(&mut self, text: &str) {
        if !text.contains("--") {
            return;
        }
        let bytes = text.as_bytes();
        let mut i = 0;
        while let Some(at) = text[i..].find("--") {
            let start = i + at;
            let end = ident_end(bytes, start + 2);
            i = end.max(start + 2);
            if start > 0 && is_ident_byte(bytes[start - 1]) || end == start + 2 {
                continue;
            }
            let name = text[start..end].to_ascii_lowercase();
            let before = text[..start].trim_end();
            let decl_start = before.rfind([';', '{', '}']).map_or(0, |p| p + 1);
            if before.ends_with("var(") || before.to_ascii_lowercase().ends_with("var(") {
                let declaration = &text[decl_start..start];
                match declaration.split_once(':') {
                    Some((property, _)) => {
                        let property = property.trim().to_ascii_lowercase();
                        if property.starts_with("--") {
                            self.feeds.entry(name).or_default().push(property);
                        } else {
                            let value = declaration.split_once(':').map_or("", |(_, v)| v);
                            self.add(&name, use_reads(&property, in_function(value)));
                        }
                    }
                    None => self.add(&name, MOVES),
                }
            } else if before.len() == decl_start || text[decl_start..start].trim().is_empty() {
                // `--x: ...` at a declaration's start: its own declaration, if a colon follows.
                if !text[end..].trim_start().starts_with(':') {
                    self.add(&name, MOVES);
                }
            } else {
                self.add(&name, MOVES);
            }
        }
    }

    fn add(&mut self, name: &str, bits: u8) {
        *self.reads.entry(name.to_string()).or_default() |= bits;
    }

    /// VAR-USES-PER-SHEET: add `later`'s uses (those of the sheets after these), as noting them
    /// after these would: read bits are a union, and each name's fed properties follow in order.
    pub(crate) fn append(&mut self, later: &VarUses) {
        for (name, bits) in &later.reads {
            *self.reads.entry(name.clone()).or_default() |= bits;
        }
        for (name, fed) in &later.feeds {
            self.feeds.entry(name.clone()).or_default().extend(fed.iter().cloned());
        }
    }
}

/// What a write of the custom property `name` reads across `sources`, following the custom
/// properties it feeds; `None` when a use may move a box.
pub(crate) fn resolve(name: &str, sources: &[&VarUses]) -> Option<u8> {
    let mut seen = vec![name.to_ascii_lowercase()];
    let mut at = 0;
    let mut reads = 0;
    while at < seen.len() {
        let current = seen[at].clone();
        at += 1;
        for uses in sources {
            reads |= uses.reads.get(&current).copied().unwrap_or(0);
            for fed in uses.feeds.get(&current).into_iter().flatten() {
                if !seen.contains(fed) {
                    seen.push(fed.clone());
                }
            }
        }
        if reads & MOVES != 0 {
            return None;
        }
    }
    Some(reads)
}

/// The custom property names in `text`, each with whether it is right inside `var(`.
/// The read bits of a `var()` use in `property`. A transform use reads as a transform only inside
/// a transform function (`scaleX(var(--x))`, its value a number or a length); as the whole value
/// (`transform: var(--t)`) the custom property can turn the transform into `none` and back (`none`,
/// or a value invalid for it), which changes what the box establishes: it may move a box.
fn use_reads(property: &str, nested: bool) -> u8 {
    match rustkit_bindings::var_use_reads(property) {
        Some(bits) if bits & rustkit_bindings::LAYER_TRANSFORM != 0 && !nested => MOVES,
        Some(bits) => bits,
        None => MOVES,
    }
}

/// Whether text that ends just before a `var(` leaves a function other than `var()` open: the
/// `var()` is inside a function (a `var()` in another's fallback is not).
fn in_function(before: &str) -> bool {
    let lower = before.to_ascii_lowercase();
    let mut open: Vec<bool> = Vec::new();
    for (i, c) in lower.char_indices() {
        match c {
            '(' => open.push(!lower[..i].ends_with("var")),
            ')' => {
                open.pop();
            }
            _ => {}
        }
    }
    open.contains(&true)
}

fn custom_names(text: &str) -> Vec<(String, bool, bool)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = text[i..].find("--") {
        let start = i + at;
        let end = ident_end(bytes, start + 2);
        i = end.max(start + 2);
        if start > 0 && is_ident_byte(bytes[start - 1]) || end == start + 2 {
            continue;
        }
        let in_var = text[..start].trim_end().to_ascii_lowercase().ends_with("var(");
        out.push((text[start..end].to_ascii_lowercase(), in_var, in_var && in_function(&text[..start])));
    }
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b >= 0x80 || b == b'\\'
}

fn ident_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_ident_byte(bytes[i]) {
        i += 1;
    }
    i
}

/// STYLE-PAINT-CHECK: what a write of the custom property `name` on `node` reads, or `None` when
/// a use that can see it may move a box. `document` holds the document sheets' uses (noted with
/// the rule index). The rest is read now, from what can reach `node` and its subtree: their
/// inline styles; the shadow trees in the subtree; the tree `node` is in; and the tree it is
/// slotted into.
pub(crate) fn custom_property_reads(node: &Rc<Node>, name: &str, document: &VarUses) -> Option<u8> {
    let mut near = VarUses::default();
    let note_tree = |root: &Rc<Node>, near: &mut VarUses| {
        for text in crate::shadow_tree::tree_style_texts(root) {
            near.note_text(&text);
        }
    };
    if let Some(root) = node.containing_shadow_root() {
        note_tree(&root, &mut near);
    }
    if let Some(root) = node.parent().and_then(|parent| parent.shadow_root()) {
        note_tree(&root, &mut near);
    }
    let mut stack = vec![node.clone()];
    while let Some(current) = stack.pop() {
        if let NodeType::Element { attributes, .. } = &current.node_type {
            if let Some(style) = attributes.get("style") {
                near.note_text(style);
            }
        }
        if let Some(root) = current.shadow_root() {
            note_tree(&root, &mut near);
            stack.push(root);
        }
        // A custom property inherits along the flat tree: a slot's assigned nodes (the host's
        // light children) inherit from it, styled by the sheets of the tree the host is in (the
        // document's are in `document`). Under manual assignment the assigned nodes are not
        // known here: the write may move a box.
        if current.is_shadow_slot() {
            let host = current.containing_shadow_root().and_then(|root| {
                let manual = root.shadow_root_init().is_some_and(|init| init.manual_slot_assignment);
                Some((root.shadow_host()?, manual))
            });
            match host {
                Some((_, true)) | None => return None,
                Some((host, false)) => {
                    let assigned = current.assigned_nodes();
                    if !assigned.is_empty() {
                        if let Some(outer) = host.containing_shadow_root() {
                            note_tree(&outer, &mut near);
                        }
                        stack.extend(assigned);
                    }
                }
            }
        }
        stack.extend(current.children().iter().cloned());
    }
    resolve(name, &[document, &near])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uses(text: &str) -> VarUses {
        let mut uses = VarUses::default();
        uses.note_text(text);
        uses
    }

    #[test]
    fn uses_are_read_from_the_declaration_they_sit_in() {
        let u = uses(".a{--x: 1; color: var(--x); transform: scale(var(--y))} .b{background-image:linear-gradient(rgba(0,0,0,var(--z)),red)}");
        assert_eq!(resolve("--x", &[&u]), Some(rustkit_bindings::LAYER_PAINT));
        assert_eq!(resolve("--y", &[&u]), Some(rustkit_bindings::LAYER_TRANSFORM | rustkit_bindings::LAYER_PAINT));
        assert_eq!(resolve("--z", &[&u]), Some(rustkit_bindings::LAYER_PAINT));
        assert_eq!(resolve("--unused", &[&u]), Some(0));
    }

    /// R1 2 (#1779): a custom property that is a transform's whole value can make it `none` and
    /// back; inside a transform function it stays a transform (`dom.rs` checks the values).
    #[test]
    fn a_whole_value_transform_use_moves_a_box() {
        let transform = Some(rustkit_bindings::LAYER_TRANSFORM | rustkit_bindings::LAYER_PAINT);
        for text in ["a{transform:var(--t)}", "a{transform: var(--u, var(--t))}", "transform:var(--t)"] {
            assert_eq!(resolve("--t", &[&uses(text)]), None, "{text}");
        }
        for text in ["a{transform:scaleX(var(--t))}", "a{rotate:calc(var(--t) * 30deg)}", "transform:translate(var(--t),0)"] {
            assert_eq!(resolve("--t", &[&uses(text)]), transform, "{text}");
        }
        let mut declared = VarUses::default();
        declared.note_declaration("transform", "var(--t)");
        declared.note_declaration("transform", "scale(var(--s))");
        assert_eq!(resolve("--t", &[&declared]), None);
        assert_eq!(resolve("--s", &[&declared]), transform);
    }

    #[test]
    fn a_layout_use_anywhere_moves_a_box() {
        assert_eq!(resolve("--w", &[&uses("a{width:var(--w)}")]), None);
        assert_eq!(resolve("--w", &[&uses("a{--v:var(--w)} b{color:var(--v)} c{height:var(--v)}")]), None, "through --v");
        assert_eq!(resolve("--t", &[&uses("@container style(--t: 1){a{color:red}}")]), None);
        assert_eq!(resolve("--n", &[&uses("width: var(--n); color: red")]), None, "an inline style");
        assert_eq!(resolve("--c", &[&uses("--a:var(--c);--c:var(--a);width:var(--a)")]), None, "a cycle ends");
    }

    #[test]
    fn bem_names_and_case() {
        let u = uses(".button--inline{width:10px} a{color:var(--Brand)}");
        assert_eq!(resolve("--inline", &[&u]), Some(0), "a class name is no custom property");
        assert_eq!(resolve("--brand", &[&u]), Some(rustkit_bindings::LAYER_PAINT));
    }
}
