//! An accessibility snapshot of one view (CH3.A8): what a platform
//! accessibility API serves, as plain data.
//!
//! The engine builds it from the DOM and the layout boxes when an
//! assistive client is listening and the page changed; the view host keeps
//! the newest one and answers the platform's synchronous questions (role,
//! name, frame, children) from it, the way it answers the input method from
//! its text-input mirror. Nothing here calls back into the engine: what the
//! client asks the page to do (press, focus, scroll into view) goes the
//! other way as an [`AxAction`], through the view's input queue.
//!
//! Node ids are the DOM's raw node ids, so an element keeps its id (and a
//! platform client keeps its object) across rebuilds while the node lives.

use crate::Role;
use std::collections::HashMap;

/// A rectangle in VIEW-LOCAL TOP-LEFT coordinates (CSS px, which are the
/// view's points): where the box is drawn now, scrolling applied.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AxRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl AxRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// No area: a box that draws nothing (a zero-size or empty element).
    pub fn is_empty(&self) -> bool {
        !(self.width > 0.0 && self.height > 0.0)
    }

    /// The smallest rectangle holding both. An empty one adds nothing.
    pub fn union(&self, other: &AxRect) -> AxRect {
        if other.is_empty() {
            return *self;
        }
        if self.is_empty() {
            return *other;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        AxRect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    /// The part of `self` inside `clip` (a zero-size rect keeps its
    /// place, moved inside).
    pub fn intersect(&self, clip: &AxRect) -> AxRect {
        let x = self.x.max(clip.x);
        let y = self.y.max(clip.y);
        let right = (self.x + self.width).min(clip.x + clip.width).max(x);
        let bottom = (self.y + self.height).min(clip.y + clip.height).max(y);
        AxRect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    /// Whether any of `self` shows inside `clip`: an overlap with area, or
    /// for a zero-size rect, its point on or inside `clip`'s edges. Nothing
    /// shows in an empty clip.
    pub fn shows_in(&self, clip: &AxRect) -> bool {
        if clip.is_empty() {
            return false;
        }
        let (cr, cb) = (clip.x + clip.width, clip.y + clip.height);
        if self.is_empty() {
            return self.x >= clip.x && self.x <= cr && self.y >= clip.y && self.y <= cb;
        }
        self.x < cr && self.x + self.width > clip.x && self.y < cb && self.y + self.height > clip.y
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// A checkbox's (radio button's, switch's) state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxChecked {
    False,
    True,
    Mixed,
}

impl AxChecked {
    /// The platform's number for it (macOS `AXValue` of a checkbox).
    pub fn as_number(self) -> i32 {
        match self {
            AxChecked::False => 0,
            AxChecked::True => 1,
            AxChecked::Mixed => 2,
        }
    }
}

/// One exposed node.
#[derive(Debug, Clone, PartialEq)]
pub struct AxNode {
    /// The DOM node's raw id (the root: the document's).
    pub id: u64,
    pub role: Role,
    /// The accessible name (aria-labelledby, aria-label, a label, the
    /// content, title or alt).
    pub name: String,
    /// Static text's text. Never a password field's value.
    pub value: Option<String>,
    pub checked: Option<AxChecked>,
    /// Heading level, 1 to 6.
    pub level: Option<u8>,
    pub rect: AxRect,
    /// In the sequential focus order or focusable by a click.
    pub focusable: bool,
    pub focused: bool,
    pub disabled: bool,
    /// Exposed children, in tree order.
    pub children: Vec<u64>,
}

impl AxNode {
    pub fn new(id: u64, role: Role) -> Self {
        Self {
            id,
            role,
            name: String::new(),
            value: None,
            checked: None,
            level: None,
            rect: AxRect::default(),
            focusable: false,
            focused: false,
            disabled: false,
            children: Vec::new(),
        }
    }

    /// Whether a press does something the client can ask for (`AXPress`).
    pub fn is_pressable(&self) -> bool {
        matches!(
            self.role,
            Role::Button
                | Role::Checkbox
                | Role::Switch
                | Role::Radio
                | Role::Link
                | Role::MenuItem
                | Role::MenuItemCheckbox
                | Role::MenuItemRadio
                | Role::Tab
                | Role::Option
                | Role::TreeItem
                | Role::ComboBox
        )
    }
}

/// A view's tree: `root` (the document) and every exposed node by id.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AxSnapshot {
    nodes: Vec<AxNode>,
    index: HashMap<u64, usize>,
    parents: HashMap<u64, u64>,
    /// The node the page's focus is on, if it is exposed.
    pub focused: Option<u64>,
    /// The page's accessibility generation when the tree was built: it
    /// moves whenever what a tree is built from changes. A tree never
    /// replaces one of a newer generation (0: untagged).
    pub generation: u64,
}

impl AxSnapshot {
    /// The tree from `nodes`, the first one the root. Children must name
    /// nodes in the list; a child named twice keeps its first parent.
    pub fn new(nodes: Vec<AxNode>) -> Self {
        let index: HashMap<u64, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        let mut parents = HashMap::new();
        for node in &nodes {
            for child in &node.children {
                parents.entry(*child).or_insert(node.id);
            }
        }
        let focused = nodes.iter().find(|n| n.focused).map(|n| n.id);
        Self {
            nodes,
            index,
            parents,
            focused,
            generation: 0,
        }
    }

    /// This tree, tagged as built at `generation`.
    pub fn with_generation(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    pub fn root(&self) -> Option<&AxNode> {
        self.nodes.first()
    }

    pub fn get(&self, id: u64) -> Option<&AxNode> {
        self.index.get(&id).map(|i| &self.nodes[*i])
    }

    /// The parent of `id`; `None` for the root and for an unknown id.
    pub fn parent(&self, id: u64) -> Option<u64> {
        self.parents.get(&id).copied()
    }

    pub fn nodes(&self) -> &[AxNode] {
        &self.nodes
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The first node, in tree order, that `keep` takes.
    pub fn find(&self, keep: impl Fn(&AxNode) -> bool) -> Option<&AxNode> {
        let root = self.root()?;
        let mut stack = vec![root.id];
        while let Some(id) = stack.pop() {
            let node = self.get(id)?;
            if keep(node) {
                return Some(node);
            }
            stack.extend(node.children.iter().rev());
        }
        None
    }

    /// Every node `keep` takes, in tree order.
    pub fn find_all(&self, keep: impl Fn(&AxNode) -> bool) -> Vec<&AxNode> {
        let mut out = Vec::new();
        let Some(root) = self.root() else { return out };
        let mut stack = vec![root.id];
        while let Some(id) = stack.pop() {
            let Some(node) = self.get(id) else { continue };
            if keep(node) {
                out.push(node);
            }
            stack.extend(node.children.iter().rev());
        }
        out
    }

    /// The deepest node whose rect holds the point (view-local top-left),
    /// the later sibling first (it is drawn over the earlier one).
    pub fn hit(&self, x: f32, y: f32) -> Option<&AxNode> {
        fn at<'a>(tree: &'a AxSnapshot, id: u64, x: f32, y: f32, depth: u32) -> Option<&'a AxNode> {
            let node = tree.get(id)?;
            if depth > 256 {
                return None;
            }
            for child in node.children.iter().rev() {
                if let Some(hit) = at(tree, *child, x, y, depth + 1) {
                    return Some(hit);
                }
            }
            node.rect.contains(x, y).then_some(node)
        }
        let root = self.root()?;
        at(self, root.id, x, y, 0).filter(|n| n.id != root.id)
    }
}

/// What an assistive client asked a node of the page to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxAction {
    /// Activate it as a click does (`AXPress`): a button's click, a
    /// checkbox's toggle.
    Press(u64),
    /// Give it the page's focus.
    Focus(u64),
    /// Scroll the view so it shows (`AXScrollToVisible`).
    ScrollIntoView(u64),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> AxSnapshot {
        let mut root = AxNode::new(1, Role::Document);
        root.rect = AxRect::new(0.0, 0.0, 100.0, 100.0);
        root.children = vec![2, 3];
        let mut a = AxNode::new(2, Role::Button);
        a.rect = AxRect::new(0.0, 0.0, 50.0, 50.0);
        a.name = "A".into();
        let mut b = AxNode::new(3, Role::Group);
        b.rect = AxRect::new(25.0, 25.0, 50.0, 50.0);
        b.children = vec![4];
        let mut c = AxNode::new(4, Role::StaticText);
        c.rect = AxRect::new(30.0, 30.0, 10.0, 10.0);
        c.value = Some("C".into());
        c.focused = true;
        AxSnapshot::new(vec![root, a, b, c])
    }

    #[test]
    fn parents_find_and_focus() {
        let t = tree();
        assert_eq!(t.parent(4), Some(3));
        assert_eq!(t.parent(1), None);
        assert_eq!(t.focused, Some(4));
        assert_eq!(t.find(|n| n.name == "A").map(|n| n.id), Some(2));
        assert_eq!(t.find_all(|n| n.role != Role::Document).len(), 3);
    }

    #[test]
    fn a_hit_is_the_deepest_and_latest_box() {
        let t = tree();
        assert_eq!(t.hit(32.0, 32.0).map(|n| n.id), Some(4));
        assert_eq!(t.hit(28.0, 28.0).map(|n| n.id), Some(3));
        assert_eq!(t.hit(5.0, 5.0).map(|n| n.id), Some(2));
        assert_eq!(t.hit(90.0, 5.0), None, "the root is not a hit");
    }

    #[test]
    fn a_clip_cuts_a_rect_and_an_empty_clip_shows_nothing() {
        let clip = AxRect::new(0.0, 0.0, 100.0, 50.0);
        let r = AxRect::new(80.0, 40.0, 40.0, 40.0);
        assert!(r.shows_in(&clip));
        assert_eq!(r.intersect(&clip), AxRect::new(80.0, 40.0, 20.0, 10.0));
        assert!(!AxRect::new(120.0, 0.0, 10.0, 10.0).shows_in(&clip));
        assert!(
            AxRect::new(10.0, 10.0, 0.0, 0.0).shows_in(&clip),
            "a zero-size box inside"
        );
        assert!(
            !r.shows_in(&AxRect::new(0.0, 0.0, 0.0, 800.0)),
            "a collapsed (0 wide) clip"
        );
    }

    #[test]
    fn a_union_ignores_empty_rects() {
        let r = AxRect::new(10.0, 10.0, 5.0, 5.0);
        assert_eq!(r.union(&AxRect::default()), r);
        assert_eq!(AxRect::default().union(&r), r);
        assert_eq!(
            r.union(&AxRect::new(0.0, 12.0, 2.0, 10.0)),
            AxRect::new(0.0, 10.0, 15.0, 12.0)
        );
    }
}
