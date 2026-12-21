use super::host::{DomHost, SharedDomHost};
use super::types::{
    svg_paint_rows_only, BoxGeometry, ControlWrites, ForcedReadProbe, MovedBy, PendingGeometry,
    StyleLines, StyleScope, FORCED_LAYOUTS_PER_TASK,
};
use rustkit_dom::Node;
use rustkit_js::JsValue;
use std::collections::HashMap;
use std::rc::Rc;

impl DomHost {
    /// Build the geometry and computed styles from the pending source, if
    /// the layout changed since script last read them.
    pub(crate) fn ensure_geometry(&mut self) {
        if let Some(source) = self.geometry_source.take() {
            let computed;
            (self.geometry, computed) = (source.source)();
            // A source with `computed_lines` returns no styles: what was
            // formatted for this layout already stays.
            if !computed.is_empty() {
                *self.computed.borrow_mut() = computed;
            }
            self.geometry_builds += 1;
        }
    }

    /// An element's computed-style lines from the last layout: formatted on
    /// the first read when the layout publishes them lazily (LAT8).
    pub(crate) fn computed_of(&self, node: usize) -> Option<String> {
        if let Some(lines) = self.computed.borrow().get(&node) {
            return Some(lines.clone());
        }
        let lines = (self.computed_lines.as_ref()?)(node)?;
        self.computed.borrow_mut().insert(node, lines.clone());
        Some(lines)
    }

    /// Whether the page's sheets have an `@container` rule (see `container_rules`).
    fn container_rules_present(&self) -> bool {
        self.container_rules.as_ref().is_none_or(|has| has())
    }

    /// REBUILD-AUDIT-READS: whether a container query could answer differently after a layout
    /// for the read `scope`. A style-only build answers `@container` queries with the last
    /// layout's container sizes, so only an element with a query container among its flat-tree
    /// ancestors (css-contain-3 §6.1 "query container": the nearest shadow-including ancestor
    /// in the flat tree with a `container-type` other than `normal`), or one that is a container
    /// itself (its pseudo-elements query it), can read a stale answer. `innerText` reads its
    /// descendants' styles too: its subtree counts. `which` names the styles asked
    /// (`StyleLines`). A page with no `@container` rule is never reached. An element whose
    /// flat-tree parent cannot be told (a host child with no assigned slot) counts as reached;
    /// an ancestor with no published style generated no box in that build, so it measures no
    /// size a layout could change, and does not.
    fn container_reach(&self, scope: &StyleScope, which: StyleLines) -> bool {
        if !self.container_rules_present() {
            return false;
        }
        let Some(node) = scope.node.as_ref() else {
            return true;
        };
        let container = |n: &Node| {
            let raw = n.id.raw();
            let has = |lines: Option<String>| lines.is_some_and(|l| l.lines().any(|r| r.starts_with("container-type\t")));
            match which {
                StyleLines::Styled => has(self.style_of(true, raw)),
                StyleLines::LastBuilt => {
                    has(self.computed_of(raw)) || (self.style_lines.is_some() && has(self.style_of(true, raw)))
                }
            }
        };
        let mut at = Some(node.clone());
        while let Some(n) = at {
            if n.is_element() && container(&n) {
                return true;
            }
            at = match n.parent() {
                Some(p) if p.shadow_root().is_some() => match n.assigned_slot() {
                    Some(slot) => Some(slot),
                    None => return true,
                },
                Some(p) => Some(p),
                None => n.shadow_host(),
            };
        }
        // `innerText`'s subtree (#1699 delta R1 nit 3: the walk is not shared with the read's).
        // Asked of the styles the read then uses (`Styled`: a fresh build, or the one just
        // made), the lines this walk formats are the read's own, kept in `style_computed`, so
        // the read formats nothing twice; only the tree is walked twice. Asked before a build
        // (`LastBuilt`), it formats the last layout's lines, which the read also uses when the
        // answer is "lay out"; when it is not, the read formats the new build's lines for the
        // same elements again. Skipping the subtree here would save that, but a container in it
        // would then cost a whole style-only build before the layout. Sharing one walk needs a
        // cheaper `container-type` probe than formatted lines (an engine-side per-node flag).
        if scope.subtree {
            // Shadow trees too: a container in a descendant host's shadow tree can sit above a
            // slotted light child the read walks (#1699 HOLD 1). The read element's own shadow
            // tree first, then every descendant's.
            let mut stack: Vec<Rc<Node>> = node.children();
            if let Some(root) = node.shadow_root() {
                stack.extend(root.children());
            }
            while let Some(n) = stack.pop() {
                if n.is_element() && container(&n) {
                    return true;
                }
                if let Some(root) = n.shadow_root() {
                    stack.extend(root.children());
                }
                stack.extend(n.children());
            }
        }
        false
    }

    /// REBUILD-AUDIT-READS: an element's computed-style lines for a read of style alone: the
    /// last style-only build's while `fresh` (`DirtyMark::style_fresh`), else the last layout's.
    pub(crate) fn style_of(&self, fresh: bool, node: usize) -> Option<String> {
        let Some(lines) = self.style_lines.as_ref().filter(|_| fresh) else {
            return self.computed_of(node);
        };
        if let Some(kept) = self.style_computed.borrow().get(&node) {
            return Some(kept.clone());
        }
        let formatted = lines(node)?;
        self.style_computed.borrow_mut().insert(node, formatted.clone());
        Some(formatted)
    }

    /// The rect of a box under a transform, its own or one above it, as x, y,
    /// width, height: the bounding box of its corners taken up the chain. At
    /// each box its transform, about where layout put it, then its sticky
    /// shift, which carries the transform's origin along; then the scroll of
    /// the scroller above, inside that scroller's own transform. `None` when
    /// no transform is on the chain, and `moved_by` is the whole answer.
    pub(super) fn transformed_rect(&self, geometry: &BoxGeometry) -> Option<(f32, f32, f32, f32)> {
        let mut chain = vec![(None, geometry)];
        let mut at = geometry.scroller;
        while let Some((node, above)) = at.and_then(|node| Some((node, self.geometry.get(&node)?))) {
            chain.push((Some(node), above));
            at = above.scroller;
        }
        if chain.iter().all(|(_, g)| g.transform.is_none()) {
            return None;
        }
        let scrolls = self.element_scrolls.borrow();
        // Each shift depends on those above it, so these go from the top.
        let mut shifts = vec![(0.0, 0.0); chain.len()];
        let mut moved = MovedBy::default();
        for (i, (node, g)) in chain.iter().enumerate().rev() {
            let before = moved.stuck;
            self.add_sticky(g, &scrolls.offsets, &mut moved);
            shifts[i] = (moved.stuck.0 - before.0, moved.stuck.1 - before.1);
            if node.is_some() && g.scrolls {
                moved.above = (0.0, 0.0);
            }
        }
        let (x, y, r, b) = (geometry.x, geometry.y, geometry.x + geometry.width, geometry.y + geometry.height);
        let mut corners = [(x, y), (r, y), (x, b), (r, b)];
        for (i, (node, g)) in chain.iter().enumerate() {
            let scroll = node.filter(|_| g.scrolls).and_then(|node| scrolls.offsets.get(&node));
            let (dx, dy) = scroll.copied().unwrap_or((0.0, 0.0));
            for c in corners.iter_mut() {
                let (px, py) = (c.0 - dx, c.1 - dy);
                let (tx, ty) = match g.transform {
                    Some(m) => (m[0] * px + m[2] * py + m[4], m[1] * px + m[3] * py + m[5]),
                    None => (px, py),
                };
                *c = (tx + shifts[i].0, ty + shifts[i].1);
            }
        }
        let (mut left, mut top) = corners[0];
        let (mut right, mut bottom) = corners[0];
        for c in &corners[1..] {
            left = left.min(c.0);
            top = top.min(c.1);
            right = right.max(c.0);
            bottom = bottom.max(c.1);
        }
        Some((left, top, right - left, bottom - top))
    }

    /// Where the window is now, script's own scroll included.
    pub(super) fn window_scroll(&self) -> (f32, f32) {
        let state = self.scroll_state.borrow();
        (state.x, state.y)
    }

    /// What the scrollers and sticky boxes above a box, and the box itself
    /// when it is sticky, have moved it by. Live: script reads a rect right
    /// after a scroll, before the engine hears of it.
    pub(super) fn moved_by(&self, geometry: &BoxGeometry) -> MovedBy {
        let scrolls = self.element_scrolls.borrow();
        let mut moved = match geometry.scroller {
            Some(above) => self.moved_by_chain(above, &scrolls.offsets),
            None => MovedBy::default(),
        };
        self.add_sticky(geometry, &scrolls.offsets, &mut moved);
        moved
    }

    /// `moved_by` for what is under the box `node`, its own scroll included.
    fn moved_by_chain(&self, node: usize, offsets: &HashMap<usize, (f32, f32)>) -> MovedBy {
        let Some(geometry) = self.geometry.get(&node) else {
            return MovedBy::default();
        };
        let mut moved = match geometry.scroller {
            Some(above) => self.moved_by_chain(above, offsets),
            None => MovedBy::default(),
        };
        self.add_sticky(geometry, offsets, &mut moved);
        if geometry.scrolls {
            if let Some((dx, dy)) = offsets.get(&node) {
                moved.scrolled = (moved.scrolled.0 + dx, moved.scrolled.1 + dy);
            }
            moved.above = (0.0, 0.0);
        }
        moved
    }

    fn add_sticky(&self, geometry: &BoxGeometry, offsets: &HashMap<usize, (f32, f32)>, moved: &mut MovedBy) {
        let Some(rule) = geometry.sticky else {
            return;
        };
        let scroll = match rule.port {
            rustkit_css::StickyPort::Window => self.window_scroll(),
            rustkit_css::StickyPort::Still => (0.0, 0.0),
            rustkit_css::StickyPort::Element(node) => offsets.get(&node).copied().unwrap_or((0.0, 0.0)),
        };
        let (x, y) = rule.shift(scroll, moved.above);
        moved.stuck = (moved.stuck.0 + x, moved.stuck.1 + y);
        moved.above = (moved.above.0 + x, moved.above.1 + y);
    }

    /// What `ensure_geometry` gives, from a layout of the DOM as it is now:
    /// when script wrote to the DOM since the last layout was published, the
    /// page is laid out again first (forced layout), as in a browser.
    /// `read` names the read for the forced-layout log (`offset`, `rect`,
    /// `computed_style`, ...).
    pub(crate) fn ensure_fresh_geometry(host: &SharedDomHost, dirty: &crate::DirtyMark, read: &'static str) {
        Self::force_layout_if_written(host, dirty, read);
        host.borrow_mut().ensure_geometry();
    }

    /// The forced layout half of `ensure_fresh_geometry`, for reads that
    /// need the layout current but not the geometry maps (the scroll
    /// maximum).
    pub(crate) fn force_layout_if_written(host: &SharedDomHost, dirty: &crate::DirtyMark, read: &'static str) {
        dirty.check_parser_sheets();
        if !dirty.needs_layout_for(read) {
            return;
        }
        // Only a paint write is pending: an inline style's (TREE-REUSE step (2)), which names
        // itself, or Web Animations' layer (LAT7c), which does not.
        let cause = match dirty.written_since_layout() {
            true => dirty.cause().unwrap_or("other"),
            false => dirty.cause().unwrap_or("animation"),
        };
        Self::force_layout(host, dirty, read, cause);
    }

    /// Lay the page out again now, through the engine's forced layout,
    /// whatever was written: `force_layout_if_written` once it decided to,
    /// and a computed read that wants hidden subtrees styled (YAHOO-Y1).
    pub(crate) fn force_layout(host: &SharedDomHost, dirty: &crate::DirtyMark, read: &'static str, cause: &'static str) {
        let forced = {
            let mut h = host.borrow_mut();
            let spent = h.forced_in_task >= FORCED_LAYOUTS_PER_TASK;
            match (h.forced_layout.clone(), spent) {
                (Some(_), true) => {
                    h.note_forced_decline("budget spent");
                    None
                }
                (forced, _) => forced,
            }
        };
        let Some(forced) = forced else {
            return;
        };
        let started = std::time::Instant::now();
        // Outside the host borrow: the build does not read the host, and
        // runs no script.
        let mut writes = {
            let mut h = host.borrow_mut();
            ControlWrites {
                values: std::mem::take(&mut h.value_writes),
                checked: std::mem::take(&mut h.checked_writes),
                // A read for hidden styles wants a build, not a frame over the published boxes.
                layer_only: dirty.only_layer_written_since_layout() && cause != "hidden_style",
                style_only: false,
                log_since: h
                    .mutation_log
                    .as_ref()
                    .map(|log| log.borrow().forced_since(dirty.unlogged_epoch() != h.forced_unlogged_epoch)),
                probe: ForcedReadProbe {
                    read,
                    cause,
                    read_node: h.forced_read_node.take(),
                    other_write_pending: dirty.beyond_animation_layer(),
                    layout_write_pending: dirty.written_since_layout(),
                },
            }
        };
        let laid = forced(&mut writes);
        let mut h = host.borrow_mut();
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        h.forced_ms += ms;
        // What the layout did not apply stays for the engine's flush.
        writes.values.append(&mut h.value_writes);
        h.value_writes = writes.values;
        writes.checked.append(&mut h.checked_writes);
        h.checked_writes = writes.checked;
        let Some(laid) = laid else {
            h.note_forced_decline("build state in use");
            return;
        };
        h.geometry.clear();
        h.computed.borrow_mut().clear();
        h.hidden_retried = false;
        h.computed_lines = laid.computed_lines;
        h.geometry_source = Some(PendingGeometry { source: laid.source, offset_size: laid.offset_size });
        // A new layout the observer tick has not read: its key moves here, not at the task's republish.
        h.layout_epoch += 1;
        h.hit_tester = laid.hit_tester;
        h.text_rects = laid.text_rects;
        // The document may have grown or shrunk: scrollTo clamps to the new
        // end, and an offset past it comes back to it.
        let scroll = h.scroll_state.clone();
        let mut s = scroll.borrow_mut();
        (s.max_x, s.max_y) = laid.max_scroll;
        s.x = s.x.min(s.max_x.max(0.0));
        s.y = s.y.min(s.max_y.max(0.0));
        h.scroll = (s.x, s.y);
        h.forced_in_task += 1;
        if !laid.framed {
            // FORCED-SUBTREE-BUILD: the next forced build splices into this one's tree.
            if let Some(log) = h.mutation_log.as_ref() {
                log.borrow_mut().forced_built();
            }
            h.forced_unlogged_epoch = dirty.unlogged_epoch();
        }
        if laid.framed {
            // LAT19: a frame over the published boxes, not a layout.
            h.forced_report.framed += 1;
            h.forced_report.framed_ms += ms;
        } else {
            h.forced_layouts += 1;
            h.forced_report.note(cause, read, ms);
        }
        dirty.laid_out();
    }

    /// REBUILD-AUDIT-READS: what `ensure_fresh_geometry` is for a read that needs computed
    /// style alone (`getComputedStyle(el).display`, `innerText`): after a write the computed
    /// style can see, style the DOM without laying it out (`force_style`). Chrome brings style
    /// up to date for such a read and lays out only for a layout-dependent property of a
    /// rendered box (CSSOM §resolved value). A write to Web Animations' layer alone keeps
    /// today's path: an animation frame over the published boxes answers it without a build
    /// (LAT19), and a build when it cannot.
    ///
    /// `scope` is the element read (and, for `innerText`, its subtree): a container query that
    /// could reach it makes the read lay out (`DomHost::container_reach`).
    pub(crate) fn ensure_fresh_style(host: &SharedDomHost, dirty: &crate::DirtyMark, read: &'static str, scope: &StyleScope) {
        dirty.check_parser_sheets();
        if dirty.style_fresh() {
            // A style-only build has every write, but it answered container queries with the
            // last layout's sizes: under a query container this read needs the layout.
            if host.borrow().container_reach(scope, StyleLines::Styled) {
                Self::force_layout(host, dirty, read, dirty.cause().unwrap_or("other"));
            }
            return;
        }
        if !dirty.needs_style() {
            return;
        }
        if dirty.only_layer_written_since_layout() {
            Self::ensure_fresh_geometry(host, dirty, read);
            return;
        }
        let cause = dirty.cause().unwrap_or("other");
        Self::force_style(host, dirty, read, cause, scope);
    }

    /// Style the page again now, without a layout pass (the engine's forced layout closure in
    /// its style-only mode), whatever was written: `ensure_fresh_style` once it decided to, and
    /// a style read that wants hidden subtrees styled (YAHOO-Y1). Counts against the task's
    /// forced-layout budget like a layout (it is a build), but not as a forced layout: the
    /// report's `styled`. The published geometry stays the last layout's, and a geometry read
    /// after it still lays out (`since_layout` is left set).
    pub(crate) fn force_style(
        host: &SharedDomHost,
        dirty: &crate::DirtyMark,
        read: &'static str,
        cause: &'static str,
        scope: &StyleScope,
    ) {
        // Container queries need the layout's container sizes: under a query container in the
        // last built styles, a forced layout, as on develop.
        if host.borrow().container_reach(scope, StyleLines::LastBuilt) {
            Self::force_layout(host, dirty, read, cause);
            return;
        }
        let forced = {
            let mut h = host.borrow_mut();
            let spent = h.forced_in_task >= FORCED_LAYOUTS_PER_TASK;
            match (h.forced_layout.clone(), spent) {
                (Some(_), true) => {
                    h.note_forced_decline("budget spent");
                    None
                }
                (forced, _) => forced,
            }
        };
        let Some(forced) = forced else {
            return;
        };
        let started = std::time::Instant::now();
        let mut writes = {
            let mut h = host.borrow_mut();
            ControlWrites {
                values: std::mem::take(&mut h.value_writes),
                checked: std::mem::take(&mut h.checked_writes),
                layer_only: false,
                style_only: true,
                log_since: None,
                probe: ForcedReadProbe {
                    read,
                    cause,
                    read_node: h.forced_read_node.take(),
                    other_write_pending: dirty.beyond_animation_layer(),
                    layout_write_pending: dirty.written_since_layout(),
                },
            }
        };
        let styled = forced(&mut writes);
        let mut h = host.borrow_mut();
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        h.forced_ms += ms;
        writes.values.append(&mut h.value_writes);
        h.value_writes = writes.values;
        writes.checked.append(&mut h.checked_writes);
        h.checked_writes = writes.checked;
        let Some(styled) = styled else {
            h.note_forced_decline("build state in use");
            return;
        };
        let old_lines = std::mem::replace(&mut h.style_lines, styled.computed_lines);
        let old_computed = std::mem::take(&mut *h.style_computed.borrow_mut());
        // The build's own styles put a query container above the element (a write this task
        // made one, or a sheet brought the first `@container` rule): its answers are the old
        // sizes' (CQ1). Set it aside and lay out instead.
        if h.container_reach(scope, StyleLines::Styled) {
            h.style_lines = old_lines;
            *h.style_computed.borrow_mut() = old_computed;
            drop(h);
            Self::force_layout(host, dirty, read, cause);
            return;
        }
        h.hidden_retried = false;
        h.forced_in_task += 1;
        h.forced_report.styled += 1;
        h.forced_report.styled_ms += ms;
        dirty.styled();
    }

    /// YAHOO-Y1: before a computed read of an element no build styled,
    /// under a `display: none` element or in `<head>`, ask the engine to
    /// style hidden subtrees and lay the page out again, once per
    /// published layout. A page that never reads such an element never
    /// pays for styling them.
    /// `style_only`: the read needs style alone, and the build is a style-only one
    /// (`force_style`); the element's style is looked up as such a read looks it up.
    pub(super) fn style_hidden_if_unstyled(host: &SharedDomHost, dirty: &crate::DirtyMark, args: &[JsValue], style_only: bool) {
        let fresh = style_only && dirty.style_fresh();
        let flags = {
            let mut h = host.borrow_mut();
            if h.hidden_retried || h.geometry.is_empty() && h.geometry_source.is_none() {
                return;
            }
            let Some(flags) = h.hidden_styles.clone() else {
                return;
            };
            let Some(node) = h.node(args) else {
                return;
            };
            // Metadata elements are never styled under a hidden ancestor.
            let metadata = node.tag_name().is_some_and(|t| {
                matches!(
                    t.to_ascii_lowercase().as_str(),
                    "script" | "style" | "meta" | "link" | "title" | "base" | "template" | "noscript"
                )
            });
            if !node.is_element() || metadata || h.style_of(fresh, node.id.raw()).is_some_and(|l| !svg_paint_rows_only(&l)) {
                return;
            }
            match h.under_unstyled_hidden(&node, fresh) {
                None => return,
                // The published layout styled the hidden subtrees: what it left
                // unstyled (a `<script>` in `<head>`, a detached tree) no build
                // styles. A forced build per read would buy nothing (#1670: 127
                // forced builds a run on yahoo).
                Some(None) if flags.walked.get() => return,
                Some(None) => flags.wanted.set(true),
                // SVG-CHILD-COMPUTED-STYLE: this svg's content alone.
                Some(Some(svg)) => flags.svg_wanted.borrow_mut().push(svg),
            }
            h.hidden_retried = true;
            (flags, node)
        };
        let (_flags, node) = flags;
        match style_only {
            true => Self::force_style(host, dirty, "computed_style", "hidden_style", &StyleScope { node: Some(node), subtree: false }),
            false => Self::force_layout(host, dirty, "computed_style", "hidden_style"),
        }
    }

    /// Whether `node` (an element with no published style) is in `<head>`,
    /// under an element whose published style is `display: none`, or under an
    /// inline `<svg>` (SVG-CHILD-COMPUTED-STYLE): the first ancestor with a
    /// published style, other than svg content's paint rows, decides. Elements
    /// of no document, or of another document's tree, are not.
    /// `Some(None)` for a hidden subtree's element, `Some(Some(svg))` for an inline svg's content
    /// (the svg's raw NodeId), `None` otherwise.
    fn under_unstyled_hidden(&self, node: &Rc<Node>, fresh: bool) -> Option<Option<usize>> {
        let Some(document) = self.document.as_ref() else {
            return None;
        };
        let in_document = |n: &Rc<Node>| {
            let mut top = n.clone();
            while let Some(p) = top.parent() {
                top = p;
            }
            Rc::ptr_eq(document.root(), &top)
        };
        let mut up = node.parent();
        while let Some(n) = up {
            if n.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("head")) {
                let head = n.parent().is_some_and(|p| document.document_element().is_some_and(|html| Rc::ptr_eq(&p, &html)));
                return head.then_some(None);
            }
            if let Some(lines) = self.style_of(fresh, n.id.raw()) {
                // SVG-CHILD-COMPUTED-STYLE: svg content not styled yet reads its paint rows alone;
                // look past it. The inline `<svg>` above it (a replaced box: its descendants have no
                // boxes) has its content styled the way a hidden subtree is, on demand.
                if svg_paint_rows_only(&lines) {
                    up = n.parent();
                    continue;
                }
                if lines.lines().any(|l| l == "display\tnone") {
                    // Hidden: and in this document's tree.
                    return in_document(&n).then_some(None);
                }
                let svg = n.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("svg"));
                return (svg && in_document(&n)).then_some(Some(n.id.raw()));
            }
            up = n.parent();
        }
        None
    }

    /// A read that wanted a forced layout answers from the last layout:
    /// one log line per script task (until `take_forced_layouts`).
    fn note_forced_decline(&mut self, why: &'static str) {
        if !std::mem::replace(&mut self.forced_declined, true) {
            tracing::info!(
                why,
                forced_layouts = self.forced_in_task,
                forced_ms = self.forced_ms,
                "Forced layout declined; reads answer from the last layout"
            );
        }
    }
}
