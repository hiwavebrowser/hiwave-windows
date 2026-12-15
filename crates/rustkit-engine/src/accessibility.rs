//! CH3.A8: a view's accessibility tree, built from its DOM and its layout
//! boxes, and what an assistive client asks of it (press, focus, scroll
//! into view).
//!
//! The tree is a snapshot ([`rustkit_a11y::AxSnapshot`]), built only when
//! a client listens and the page changed ([`Engine::accessibility_key`]),
//! never on a frame of its own. Roles come from HTML semantics and ARIA,
//! names from `aria-labelledby`, `aria-label`, a `<label>`, the content,
//! `title` or `alt` (the accessible-name computation's common cases), and
//! frames from the boxes, in view-local top-left coordinates with the
//! window's and the scrollers' offsets applied.
//!
//! Elements with no semantics of their own (`div`, `span`, `p`, ...) are
//! not nodes: what they hold is hoisted to the nearest exposed ancestor,
//! so a client walks the controls and the text, not the markup. A
//! control's content (a button's label, a checkbox's) is its name, not
//! children of its own.
//!
//! Not yet: transforms and sticky shifts on frames, text fields' values,
//! tables, live regions, content pages (the app turns the tree on for its
//! own views only).

use super::*;
use rustkit_a11y::{AxAction, AxChecked, AxNode, AxRect, AxSnapshot, Role};

/// Where a node's boxes are drawn and whether any of them is visible.
#[derive(Debug, Clone, Copy)]
struct BoxInfo {
    rect: AxRect,
    visible: bool,
}

/// What a snapshot was built from: the document, its last display list,
/// ARIA changes since paint, the viewport's scroll and the page's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessibilityKey {
    nav: u64,
    frame: u64,
    aria: u64,
    scroll: (u32, u32),
    focus: Option<usize>,
}

/// Elements that never show and are never exposed.
const NEVER_EXPOSED: &[&str] = &[
    "head", "script", "style", "template", "noscript", "title", "meta", "link", "base",
];

/// Roles whose content is their name, not children (ARIA "children
/// presentational").
fn childless(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::Checkbox
            | Role::Radio
            | Role::Switch
            | Role::TextBox
            | Role::SearchBox
            | Role::ComboBox
            | Role::Img
            | Role::Separator
            | Role::Slider
            | Role::ProgressBar
            | Role::ScrollBar
            | Role::Tab
            | Role::MenuItem
            | Role::MenuItemCheckbox
            | Role::MenuItemRadio
            | Role::Option
    )
}

/// Roles named from their content when nothing else names them.
fn named_from_content(role: Role) -> bool {
    (childless(role)
        && !matches!(
            role,
            Role::TextBox | Role::SearchBox | Role::ComboBox | Role::Img | Role::Slider
        ))
        || matches!(
            role,
            Role::Link
                | Role::Heading
                | Role::TreeItem
                | Role::Cell
                | Role::ColumnHeader
                | Role::RowHeader
        )
}

/// Runs of white space as one space, trimmed.
fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Every box's border box in VIEWPORT coordinates, united per node: the
/// window's scroll applied except inside a fixed box, and each element
/// scroller's own scroll applied to what it holds.
fn collect_boxes(layout: &LayoutBox, scroll: (f32, f32)) -> HashMap<usize, BoxInfo> {
    struct At {
        scroll: (f32, f32),
        /// The element scrollers' offsets above.
        inner: (f32, f32),
        /// In a fixed box: the window's scroll does not move it.
        held: bool,
        /// What the clipping boxes above leave showing (viewport coords).
        clip: Option<AxRect>,
    }
    fn walk(b: &LayoutBox, at: &At, depth: u32, out: &mut HashMap<usize, BoxInfo>) {
        if depth > 1024 {
            return;
        }
        let fixed = b.position == rustkit_layout::Position::Fixed;
        let held = at.held || fixed;
        // A fixed box escapes the clips of the boxes above it.
        let clip = if fixed { None } else { at.clip };
        let (dx, dy) = if held {
            at.inner
        } else {
            (at.inner.0 + at.scroll.0, at.inner.1 + at.scroll.1)
        };
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let place = |r: rustkit_layout::Rect| {
            AxRect::new(
                finite(r.x - dx),
                finite(r.y - dy),
                finite(r.width).max(0.0),
                finite(r.height).max(0.0),
            )
        };
        let rect = place(b.dimensions.border_box());
        // Cut off by an `overflow` box above (a collapsed sidebar): not
        // shown at all.
        let clipped_out = clip.is_some_and(|c| !rect.shows_in(&c));
        if !clipped_out {
            let rect = clip.map_or(rect, |c| rect.intersect(&c));
            let visible = b.style.visibility == rustkit_css::Visibility::Visible;
            let mut note = |node: usize| {
                out.entry(node)
                    .and_modify(|info: &mut BoxInfo| {
                        info.rect = info.rect.union(&rect);
                        info.visible |= visible;
                    })
                    .or_insert(BoxInfo { rect, visible });
            };
            if let Some(node) = b.node_id {
                note(node);
            }
            // A text run has no node of its own: its sources are the DOM
            // text nodes it was built from (the run's rect stands for each).
            for source in &b.text_sources {
                note(source.node);
            }
        }
        let clip = if b.clips_its_content() {
            let padding = place(b.dimensions.padding_box());
            Some(clip.map_or(padding, |c| padding.intersect(&c)))
        } else {
            clip
        };
        let inner = if b.is_element_scroller() {
            let (sx, sy) = b.element_scroll.get();
            (at.inner.0 + sx, at.inner.1 + sy)
        } else {
            at.inner
        };
        let under = At {
            scroll: at.scroll,
            inner,
            held,
            clip,
        };
        for child in &b.children {
            walk(child, &under, depth + 1, out);
        }
    }
    let mut out = HashMap::new();
    walk(
        layout,
        &At {
            scroll,
            inner: (0.0, 0.0),
            held: false,
            clip: None,
        },
        0,
        &mut out,
    );
    out
}

struct Builder<'a> {
    engine: &'a Engine,
    id: EngineViewId,
    boxes: &'a HashMap<usize, BoxInfo>,
    /// `<label for=...>` by the id it names.
    labels_for: HashMap<String, Vec<Rc<Node>>>,
    doc: &'a Document,
    focus: Option<usize>,
    nodes: Vec<AxNode>,
}

impl Builder<'_> {
    fn shown(&self, raw: usize) -> Option<BoxInfo> {
        self.boxes.get(&raw).copied().filter(|info| info.visible)
    }

    /// The exposed nodes for the children of `node`, in tree order.
    fn children_of(&mut self, node: &Rc<Node>, depth: u32) -> Vec<u64> {
        let mut out = Vec::new();
        if depth > 512 {
            return out;
        }
        for child in node.children() {
            out.extend(self.expose(&child, depth + 1));
        }
        out
    }

    /// `node` as an exposed node (its id), or what it holds hoisted (an
    /// element with no semantics), or nothing (hidden, not rendered).
    fn expose(&mut self, node: &Rc<Node>, depth: u32) -> Vec<u64> {
        let raw = node.id.raw();
        match &node.node_type {
            NodeType::Text(text) => {
                let Some(info) = self.shown(raw) else {
                    return Vec::new();
                };
                let text = collapse(text);
                if text.is_empty() {
                    return Vec::new();
                }
                let mut ax = AxNode::new(raw as u64, Role::StaticText);
                ax.value = Some(text);
                ax.rect = info.rect;
                self.nodes.push(ax);
                vec![raw as u64]
            }
            NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                let tag = tag_name.to_ascii_lowercase();
                if NEVER_EXPOSED.contains(&tag.as_str())
                    || attr_is(attributes.get("aria-hidden"), "true")
                {
                    return Vec::new();
                }
                if tag == "input" && attr_is(attributes.get("type"), "hidden") {
                    return Vec::new();
                }
                let role = role_of(node, &tag, attributes);
                let info = self.shown(raw);
                let (Some(role), Some(info)) = (role, info) else {
                    // No semantics, no box (`display: contents`) or hidden
                    // (`visibility: hidden`, whose children may show).
                    return self.children_of(node, depth);
                };
                let mut ax = AxNode::new(raw as u64, role);
                ax.rect = info.rect;
                ax.level = heading_level(&tag, attributes);
                ax.focusable =
                    Engine::focus_tab_index(node).is_some() && !Engine::focus_blocked(node);
                ax.focused = self.focus == Some(raw);
                ax.disabled = Engine::in_disabled_control(node.clone())
                    || attr_is(attributes.get("aria-disabled"), "true");
                ax.checked = self.checked(raw, &tag, role, attributes);
                if ax.rect.is_empty() && matches!(role, Role::Checkbox | Role::Radio | Role::Switch)
                {
                    // A visually hidden input drawn by its label (a toggle
                    // switch): the label's box is the control on screen.
                    if let Some(rect) = self.enclosing_label_rect(node) {
                        ax.rect = rect;
                    }
                }
                ax.name = self.name_of(node, &tag, role, attributes);
                let at = self.nodes.len();
                self.nodes.push(ax);
                if !childless(role) {
                    let children = self.children_of(node, depth);
                    self.nodes[at].children = children;
                }
                vec![raw as u64]
            }
            _ => Vec::new(),
        }
    }

    fn checked(
        &self,
        raw: usize,
        tag: &str,
        role: Role,
        attributes: &rustkit_dom::AttrMap,
    ) -> Option<AxChecked> {
        if !matches!(
            role,
            Role::Checkbox
                | Role::Radio
                | Role::Switch
                | Role::MenuItemCheckbox
                | Role::MenuItemRadio
        ) {
            return None;
        }
        let native = tag == "input"
            && attributes.get("type").is_some_and(|t| {
                t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")
            });
        if native {
            return Some(if self.engine.checked_in(self.id, raw, attributes) {
                AxChecked::True
            } else {
                AxChecked::False
            });
        }
        Some(
            match attributes
                .get("aria-checked")
                .map(|v| v.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("true") => AxChecked::True,
                Some("mixed") => AxChecked::Mixed,
                _ => AxChecked::False,
            },
        )
    }

    fn enclosing_label_rect(&self, node: &Rc<Node>) -> Option<AxRect> {
        let mut at = node.parent();
        while let Some(n) = at {
            if n.tag_name()
                .is_some_and(|t| t.eq_ignore_ascii_case("label"))
            {
                return self
                    .shown(n.id.raw())
                    .map(|i| i.rect)
                    .filter(|r| !r.is_empty());
            }
            at = n.parent();
        }
        None
    }

    /// The accessible name: `aria-labelledby`, `aria-label`, a control's
    /// labels, the content for the roles named from it, `title`, `alt`,
    /// a field's placeholder.
    fn name_of(
        &self,
        node: &Rc<Node>,
        tag: &str,
        role: Role,
        attributes: &rustkit_dom::AttrMap,
    ) -> String {
        if let Some(ids) = attributes.get("aria-labelledby") {
            let name = ids
                .split_whitespace()
                .filter_map(|id| self.doc.get_element_by_id(id))
                .map(|el| self.text_of(&el, 0))
                .collect::<Vec<_>>()
                .join(" ");
            let name = collapse(&name);
            if !name.is_empty() {
                return name;
            }
        }
        if let Some(label) = attributes
            .get("aria-label")
            .map(|v| collapse(v))
            .filter(|l| !l.is_empty())
        {
            return label;
        }
        if matches!(tag, "input" | "textarea" | "select") {
            if tag == "input" {
                let kind = attributes
                    .get("type")
                    .map(|t| t.to_ascii_lowercase())
                    .unwrap_or_default();
                match kind.as_str() {
                    "submit" | "reset" | "button" => {
                        let value = attributes
                            .get("value")
                            .map(|v| collapse(v))
                            .unwrap_or_default();
                        if !value.is_empty() {
                            return value;
                        }
                        return match kind.as_str() {
                            "submit" => "Submit".to_string(),
                            "reset" => "Reset".to_string(),
                            _ => String::new(),
                        };
                    }
                    "image" => {
                        if let Some(alt) = attributes
                            .get("alt")
                            .map(|v| collapse(v))
                            .filter(|a| !a.is_empty())
                        {
                            return alt;
                        }
                    }
                    _ => {}
                }
            }
            let mut parts = Vec::new();
            if let Some(id) = attributes.get("id") {
                for label in self.labels_for.get(id).into_iter().flatten() {
                    parts.push(self.text_of(label, 0));
                }
            }
            let mut at = node.parent();
            while let Some(n) = at {
                if n.tag_name()
                    .is_some_and(|t| t.eq_ignore_ascii_case("label"))
                {
                    if n.get_attribute("for").is_none() {
                        parts.push(self.text_of(&n, 0));
                    }
                    break;
                }
                at = n.parent();
            }
            let name = collapse(&parts.join(" "));
            if !name.is_empty() {
                return name;
            }
        }
        if named_from_content(role) {
            let name = collapse(&self.text_of(node, 0));
            if !name.is_empty() {
                return name;
            }
        }
        for attr in ["title", "alt"] {
            if let Some(v) = attributes
                .get(attr)
                .map(|v| collapse(v))
                .filter(|v| !v.is_empty())
            {
                return v;
            }
        }
        if matches!(role, Role::TextBox | Role::SearchBox) {
            if let Some(v) = attributes
                .get("placeholder")
                .map(|v| collapse(v))
                .filter(|v| !v.is_empty())
            {
                return v;
            }
        }
        String::new()
    }

    /// The rendered text under `node`: its text nodes that show, an
    /// element's `aria-label` in place of its content, nothing from
    /// `aria-hidden` subtrees or a field's own content.
    fn text_of(&self, node: &Rc<Node>, depth: u32) -> String {
        if depth > 256 {
            return String::new();
        }
        match &node.node_type {
            NodeType::Text(text) => {
                let shown = match self.boxes.get(&node.id.raw()) {
                    Some(info) => info.visible,
                    // A control that draws its own label (a `<button>`'s
                    // text has no box of its own): its text counts when the
                    // element it is in shows. Under `display: none` that
                    // element has no box either.
                    None => node
                        .parent()
                        .is_some_and(|p| self.shown(p.id.raw()).is_some()),
                };
                if shown {
                    text.clone()
                } else {
                    String::new()
                }
            }
            NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                let tag = tag_name.to_ascii_lowercase();
                if NEVER_EXPOSED.contains(&tag.as_str())
                    || matches!(tag.as_str(), "select" | "textarea")
                    || attr_is(attributes.get("aria-hidden"), "true")
                {
                    return String::new();
                }
                if depth > 0 {
                    if let Some(label) = attributes
                        .get("aria-label")
                        .map(|v| collapse(v))
                        .filter(|l| !l.is_empty())
                    {
                        return format!(" {label} ");
                    }
                }
                node.children()
                    .iter()
                    .map(|c| self.text_of(c, depth + 1))
                    .collect()
            }
            _ => String::new(),
        }
    }
}

fn attr_is<S: AsRef<str>>(value: Option<S>, want: &str) -> bool {
    value.is_some_and(|v| v.as_ref().trim().eq_ignore_ascii_case(want))
}

fn heading_level(tag: &str, attributes: &rustkit_dom::AttrMap) -> Option<u8> {
    if let Some(level) = attributes
        .get("aria-level")
        .and_then(|l| l.trim().parse::<u8>().ok())
    {
        return Some(level.clamp(1, 9));
    }
    match tag {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

/// The role an element is exposed with, or `None` for one with no
/// semantics of its own (its content is hoisted). An explicit `role`
/// (its first known token) wins over the tag's.
fn role_of(node: &Rc<Node>, tag: &str, attributes: &rustkit_dom::AttrMap) -> Option<Role> {
    let focusable = Engine::focus_tab_index(node).is_some();
    if let Some(explicit) = attributes.get("role") {
        if let Some(role) = explicit.split_whitespace().find_map(Role::from_str) {
            return match role {
                // A focusable element keeps a node: a client must reach it.
                Role::Presentation | Role::None | Role::Generic => focusable.then_some(Role::Group),
                role => Some(role),
            };
        }
    }
    let implicit = match tag {
        "button" => Some(Role::Button),
        "a" | "area" if attributes.contains_key("href") => Some(Role::Link),
        "input" => Some(
            match attributes
                .get("type")
                .map(|t| t.to_ascii_lowercase())
                .as_deref()
            {
                Some("checkbox") => Role::Checkbox,
                Some("radio") => Role::Radio,
                Some("button" | "submit" | "reset" | "image") => Role::Button,
                Some("range") => Role::Slider,
                Some("search") => Role::SearchBox,
                _ => Role::TextBox,
            },
        ),
        "textarea" => Some(Role::TextBox),
        "select" => Some(Role::ComboBox),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(Role::Heading),
        "img" => (!attributes.get("alt").is_some_and(|a| a.is_empty())).then_some(Role::Img),
        "ul" | "ol" | "menu" => Some(Role::List),
        "li" => Some(Role::ListItem),
        "dialog" => Some(Role::Dialog),
        "nav" => Some(Role::Navigation),
        "main" => Some(Role::Main),
        "aside" => Some(Role::Complementary),
        "hr" => Some(Role::Separator),
        "progress" => Some(Role::ProgressBar),
        _ => None,
    };
    implicit.or_else(|| {
        (focusable || Engine::editing_host_of(node).is_some_and(|(h, _)| h == node.id.raw()))
            .then_some(Role::Group)
    })
}

impl Engine {
    /// What the view's accessibility snapshot would be built from now
    /// (`None` without the view). A caller keeps the key of the last tree
    /// it built and builds again only when this differs: that compare is
    /// all an unchanged page costs.
    pub fn accessibility_key(&self, id: EngineViewId) -> Option<AccessibilityKey> {
        let view = self.views.get(&id)?;
        Some(AccessibilityKey {
            nav: view.nav_id,
            frame: view.frame_generation,
            aria: view.lay.aria_generation.get(),
            scroll: (
                view.scroll_offset.0.to_bits(),
                view.scroll_offset.1.to_bits(),
            ),
            focus: self.page_focus(id),
        })
    }

    /// The view's accessibility tree as it is drawn now: the document as
    /// the root (the viewport's rect), then its exposed nodes. `None`
    /// before the view has a document.
    pub fn accessibility_snapshot(&self, id: EngineViewId) -> Option<AxSnapshot> {
        let view = self.views.get(&id)?;
        let document = view.document.clone()?;
        let boxes = match view.layout.as_deref() {
            Some(layout) => collect_boxes(layout, view.scroll_offset),
            None => HashMap::new(),
        };
        let mut labels_for: HashMap<String, Vec<Rc<Node>>> = HashMap::new();
        for label in document.get_elements_by_tag_name("label") {
            if let Some(target) = label.get_attribute("for") {
                labels_for
                    .entry(target.to_string())
                    .or_default()
                    .push(label.clone());
            }
        }
        let mut builder = Builder {
            engine: self,
            id,
            boxes: &boxes,
            labels_for,
            doc: &document,
            focus: self.page_focus(id),
            nodes: Vec::new(),
        };
        let root = document.root().clone();
        let mut top = AxNode::new(root.id.raw() as u64, Role::Document);
        if let Some((w, h)) = self.view_viewport(id) {
            top.rect = AxRect::new(0.0, 0.0, w, h);
        }
        builder.nodes.push(top);
        let children = builder.children_of(&root, 0);
        builder.nodes[0].children = children;
        Some(AxSnapshot::new(builder.nodes))
    }

    /// Where `raw`'s boxes are drawn, in viewport coordinates.
    fn accessibility_rect(&self, id: EngineViewId, raw: usize) -> Option<AxRect> {
        let view = self.views.get(&id)?;
        let boxes = collect_boxes(view.layout.as_deref()?, view.scroll_offset);
        boxes.get(&raw).map(|info| info.rect)
    }

    /// Do what an assistive client asked (CH3.A8). A press is the
    /// element's click: the page's `click` listeners run and its default
    /// action follows (a checkbox toggles, a label clicks its control, a
    /// submit button submits), as `HTMLElement.click()` does, after the
    /// element takes the focus when it is focusable. What the press
    /// submitted comes back as the outcome's `navigate`.
    pub fn accessibility_action(&mut self, id: EngineViewId, action: AxAction) -> ClickOutcome {
        match action {
            AxAction::Press(raw) => self.accessibility_press(id, raw as usize),
            AxAction::Focus(raw) => {
                let raw = raw as usize;
                if let Some(node) = self.node(id, raw) {
                    if Self::focus_tab_index(&node).is_some() && !Self::focus_blocked(&node) {
                        self.move_focus(id, Some(raw));
                    }
                }
                ClickOutcome {
                    focused: self.focused_tag(id),
                    navigate: None,
                }
            }
            AxAction::ScrollIntoView(raw) => {
                self.accessibility_scroll_into_view(id, raw as usize);
                ClickOutcome {
                    focused: self.focused_tag(id),
                    navigate: None,
                }
            }
        }
    }

    fn accessibility_press(&mut self, id: EngineViewId, raw: usize) -> ClickOutcome {
        let _hold = wgate::hold("click");
        let none = |engine: &Engine| ClickOutcome {
            focused: engine.focused_tag(id),
            navigate: None,
        };
        let Some(node) = self.node(id, raw).filter(|n| n.is_element()) else {
            return none(self);
        };
        if Self::in_disabled_control(node.clone())
            || attr_is(node.get_attribute("aria-disabled"), "true")
        {
            return none(self);
        }
        if Self::focus_tab_index(&node).is_some() && !Self::focus_blocked(&node) {
            self.move_focus(id, Some(raw));
        }
        // The click's coordinates: the middle of the element as drawn.
        let (x, y) = self
            .accessibility_rect(id, raw)
            .map(|r| r.center())
            .unwrap_or((0.0, 0.0));
        // A submit asked for outside this press is not this press's.
        self.take_submit_request(id);
        self.click_element(id, raw, x, y);
        let submitted = self.take_submit_request(id).and_then(|(form, submitter)| {
            let form = self
                .views
                .get(&id)?
                .document
                .as_ref()?
                .get_node(rustkit_dom::NodeId::new(form))?;
            self.form_submission(id, &form, submitter)
                .and_then(|sub| self.submission_here(id, sub))
        });
        self.settle_pointer_restyle(id);
        ClickOutcome {
            focused: self.focused_tag(id),
            navigate: submitted,
        }
    }

    /// Scroll the viewport the least that shows `raw` (its top when it is
    /// taller than the viewport).
    fn accessibility_scroll_into_view(&mut self, id: EngineViewId, raw: usize) {
        let (Some(rect), Some((w, h))) = (self.accessibility_rect(id, raw), self.view_viewport(id))
        else {
            return;
        };
        fn shift(start: f32, size: f32, view: f32) -> f32 {
            if start < 0.0 {
                start
            } else if start + size > view {
                (start + size - view).min(start)
            } else {
                0.0
            }
        }
        let dx = shift(rect.x, rect.width, w);
        let dy = shift(rect.y, rect.height, h);
        if dx != 0.0 || dy != 0.0 {
            // `scroll_view` takes a wheel's delta: +x scrolls right, +y up.
            if let Err(e) = self.scroll_view(id, dx, -dy) {
                debug!(?id, error = %e, "scroll into view for accessibility failed");
            }
        }
    }
}
