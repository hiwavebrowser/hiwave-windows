use crate::{
    grid, is_scroll_container, BoxType, Dimensions, LayoutBox, Position, PositionOffsets, Rect,
    StickyOffsets, StickyState, FIXED_BOXES_PLACED,
};
use rustkit_css::Length;

/// The scrollport each kind of box under a box answers to: an absolute box
/// is in the scrolling box of its containing block, and a fixed box in none,
/// unless a transform holds it.
#[derive(Clone, Copy)]
struct StickyPorts {
    flow: StickyScrollport,
    absolute: StickyScrollport,
    fixed: StickyScrollport,
}

#[derive(Clone, Copy)]
struct StickyScrollport {
    port: rustkit_css::StickyPort,
    rect: Rect,
}

impl LayoutBox {
    /// Give every `position: sticky` box of a finished layout its rule, on
    /// the root box. `viewport` is the window's size.
    pub fn stamp_sticky(&self, viewport: (f32, f32)) {
        let window = Rect::new(0.0, 0.0, viewport.0, viewport.1);
        let scrollport = |port| StickyScrollport { port, rect: window };
        let ports = StickyPorts {
            flow: scrollport(rustkit_css::StickyPort::Window),
            absolute: scrollport(rustkit_css::StickyPort::Window),
            fixed: scrollport(rustkit_css::StickyPort::Still),
        };
        let mut paths = Vec::new();
        self.find_sticky(ports, &self.dimensions, &mut Vec::new(), &mut paths);
        *self.sticky_paths.borrow_mut() = paths;
    }

    fn find_sticky(
        &self,
        ports: StickyPorts,
        containing_block: &Dimensions,
        path: &mut Vec<usize>,
        paths: &mut Vec<Vec<usize>>,
    ) {
        let own = match self.position {
            Position::Absolute => ports.absolute,
            Position::Fixed => ports.fixed,
            _ => ports.flow,
        };
        if self.style.position == rustkit_css::Position::Sticky
            && self.node_id.is_some()
            && !matches!(self.box_type, BoxType::Text(_) | BoxType::AnonymousBlock | BoxType::LineBreak)
        {
            self.sticky_rule.set(Some(self.sticky_rule_in(own, containing_block)));
            paths.push(path.clone());
        }
        let inner = match self.node_id {
            Some(node) if self.is_element_scroller() => StickyScrollport {
                port: rustkit_css::StickyPort::Element(node),
                rect: self.dimensions.content,
            },
            _ => own,
        };
        let positioned = self.position != Position::Static || self.style.position != rustkit_css::Position::Static;
        let under = StickyPorts {
            flow: inner,
            absolute: if positioned { inner } else { ports.absolute },
            fixed: if self.style.effective_transform().is_identity() { ports.fixed } else { inner },
        };
        // A scroller holds its children across all it can scroll to.
        let scrolled_extent = self.is_element_scroller().then(|| {
            let (x, y) = self.element_scroll_max();
            let mut extent = self.dimensions.clone();
            extent.content.width += x;
            extent.content.height += y;
            extent
        });
        let held = match &scrolled_extent {
            Some(extent) => extent,
            None if matches!(self.box_type, BoxType::Inline | BoxType::Text(_) | BoxType::LineBreak) => containing_block,
            None => &self.dimensions,
        };
        for (index, child) in self.children.iter().enumerate() {
            path.push(index);
            child.find_sticky(under, held, path, paths);
            path.pop();
        }
    }

    fn sticky_rule_in(&self, port: StickyScrollport, containing_block: &Dimensions) -> rustkit_css::StickyRule {
        let mut basis = Dimensions::default();
        basis.content = port.rect;
        let insets = self.resolved_offsets(&basis);
        let bx = self.dimensions.border_box();
        let cb = containing_block.content;
        let margin = &self.dimensions.margin;
        rustkit_css::StickyRule {
            port: port.port,
            scrollport: (port.rect.x, port.rect.y, port.rect.width, port.rect.height),
            natural: (bx.x, bx.y, bx.width, bx.height),
            top: insets.top,
            right: insets.right,
            bottom: insets.bottom,
            left: insets.left,
            room_x: (
                (cb.x + margin.left - bx.x).min(0.0),
                (cb.x + cb.width - margin.right - bx.x - bx.width).max(0.0),
            ),
            room_y: (
                (cb.y + margin.top - bx.y).min(0.0),
                (cb.y + cb.height - margin.bottom - bx.y - bx.height).max(0.0),
            ),
        }
    }

    /// Work out every sticky box's shift for the scrolls as they are, on the
    /// root box. Visits the sticky boxes only: every pointer move comes here.
    pub fn stamp_sticky_shifts(&self, window_scroll: (f32, f32)) {
        for path in self.sticky_paths.borrow().iter() {
            let (mut at, mut above, mut scroller) = (self, (0.0, 0.0), None);
            // What a fixed box starts from: only what moves its containing
            // block, a transform, moves it.
            let mut at_transform = (0.0, 0.0);
            for &index in path {
                if at.position == Position::Fixed {
                    above = at_transform;
                }
                let shift = at.sticky_shift.get();
                above = (above.0 + shift.0, above.1 + shift.1);
                if at.is_element_scroller() {
                    above = (0.0, 0.0);
                    scroller = at.node_id.map(|node| (node, at.element_scroll.get()));
                }
                if !at.style.effective_transform().is_identity() {
                    at_transform = above;
                }
                let Some(child) = at.children.get(index) else {
                    break;
                };
                at = child;
            }
            let Some(rule) = at.sticky_rule.get() else {
                continue;
            };
            let scroll = match rule.port {
                rustkit_css::StickyPort::Window => window_scroll,
                rustkit_css::StickyPort::Still => (0.0, 0.0),
                rustkit_css::StickyPort::Element(node) => match scroller {
                    Some((nearest, offset)) if nearest == node => offset,
                    _ => self.element_scroll_of(node),
                },
            };
            at.sticky_shift.set(rule.shift(scroll, above));
        }
    }

    /// Set position offsets.
    pub fn set_offsets(
        &mut self,
        top: Option<f32>,
        right: Option<f32>,
        bottom: Option<f32>,
        left: Option<f32>,
    ) {
        self.offsets = PositionOffsets {
            top,
            right,
            bottom,
            left,
        };
    }

    /// Update sticky positions based on scroll state.
    ///
    /// This should be called before building the display list when scroll has changed.
    /// It recursively updates all sticky elements in the tree based on the current
    /// scroll position relative to their containing blocks.
    pub fn update_sticky_positions(&mut self, scroll_x: f32, scroll_y: f32, container_rect: Rect) {
        // Update this element's sticky state if it's sticky
        if let Some(ref mut sticky_state) = self.sticky_state {
            sticky_state.update(scroll_y, container_rect);

            // Apply the sticky adjustment to dimensions if stuck
            if sticky_state.is_stuck {
                if let Some(stuck_rect) = sticky_state.stuck_rect {
                    // Adjust content position to the stuck position
                    // We need to account for margin/border/padding
                    let border_box = self.dimensions.border_box();
                    let dy = stuck_rect.y - border_box.y;
                    self.dimensions.content.y += dy;

                    // Handle horizontal sticky if applicable
                    if sticky_state.offsets.left.is_some() || sticky_state.offsets.right.is_some() {
                        let dx = stuck_rect.x - border_box.x;
                        self.dimensions.content.x += dx;
                    }
                }
            }
        }

        // Determine the container rect for children
        // For scroll containers, use the content rect; otherwise pass through
        let child_container = if is_scroll_container(self.style.overflow_x, self.style.overflow_y) {
            self.dimensions.content
        } else {
            container_rect
        };

        // Recursively update children
        for child in &mut self.children {
            child.update_sticky_positions(scroll_x, scroll_y, child_container);
        }
    }

    /// Reset sticky positions to their original normal flow positions.
    ///
    /// Call this before relayout or when scroll position is reset.
    pub fn reset_sticky_positions(&mut self) {
        if let Some(ref sticky_state) = self.sticky_state {
            // Restore original position
            let original = sticky_state.original_rect;
            let border_box = self.dimensions.border_box();

            // Calculate offset from current to original
            let dx = original.x - border_box.x;
            let dy = original.y - border_box.y;

            self.dimensions.content.x += dx;
            self.dimensions.content.y += dy;
        }

        // Reset sticky state
        if let Some(ref mut sticky_state) = self.sticky_state {
            sticky_state.is_stuck = false;
            sticky_state.stuck_rect = None;
        }

        // Recursively reset children
        for child in &mut self.children {
            child.reset_sticky_positions();
        }
    }

    /// Whether this box is the containing block of the `position: fixed`
    /// boxes inside it, which then move with it instead of staying in the
    /// viewport (css-transforms-1 §3, filter-effects-1 §5, css-contain-2
    /// §3; the list is Chrome for Testing 148's, LAY2): any transform, an
    /// identity one included (`transform`, `translate`, `rotate`, `scale`),
    /// `perspective`, `transform-style: preserve-3d`, a `filter` or
    /// `backdrop-filter`, `will-change` naming one of those, `contain:
    /// layout | paint | strict | content`, `content-visibility: auto |
    /// hidden`. Not an inline box, which no transform applies to.
    pub fn holds_fixed_boxes(&self) -> bool {
        let style = &self.style;
        !matches!(
            self.box_type,
            BoxType::Inline | BoxType::Text(_) | BoxType::LineBreak | BoxType::AnonymousBlock
        ) && (!style.transform.ops.is_empty()
            || style.translate.is_some()
            || style.rotate.is_some()
            || style.scale.is_some()
            || style.stacks
                & (rustkit_css::STACKS_PERSPECTIVE
                    | rustkit_css::STACKS_PRESERVE_3D
                    | rustkit_css::STACKS_CONTENT_VISIBILITY)
                != 0
            || !style.filter.is_empty()
            || !style.backdrop_filter.is_empty()
            || style.will_change_holds_fixed
            || style.contain_holds_fixed)
    }

    /// Put every `position: fixed` box under this one where its insets say,
    /// against its real containing block: the viewport, or the padding box
    /// of the nearest ancestor that `holds_fixed_boxes` (`holder`).
    ///
    /// A fixed box is first placed against the viewport while its parent is
    /// laid out, at the parent's position of that moment. Every later move
    /// of an ancestor (an absolute box going from its static position to
    /// its insets, a flex or grid item being placed, a relative offset)
    /// carries the whole subtree, the fixed box with it: one inside
    /// `position: absolute; left: 400px; top: 10px` whose static position
    /// was (0, 20) ended up (400, -10) away from its own `left` / `top`.
    /// So the insets are applied again once nothing above moves. An axis
    /// with no inset keeps the static position, which does move with the
    /// ancestors.
    /// A `position: fixed` box somewhere under this one.
    pub(crate) fn has_fixed_box_below(&self) -> bool {
        self.children.iter().any(|c| c.position == Position::Fixed || c.has_fixed_box_below())
    }

    pub(crate) fn reanchor_fixed_boxes(&mut self, holder: Option<&Dimensions>) {
        let own = self.holds_fixed_boxes().then(|| self.abspos_containing_block());
        let holder = own.as_ref().or(holder);
        for child in &mut self.children {
            if child.position == Position::Fixed {
                let containing_block = match holder {
                    Some(holder) => Some(holder.clone()),
                    None => (child.viewport.0 > 0.0 && child.viewport.1 > 0.0).then(|| Dimensions {
                        content: Rect::new(0.0, 0.0, child.viewport.0, child.viewport.1),
                        ..Default::default()
                    }),
                };
                if let Some(containing_block) = containing_block {
                    let (x, y) = (child.dimensions.content.x, child.dimensions.content.y);
                    child.apply_position_offsets_absolute(&containing_block);
                    let (dx, dy) = (child.dimensions.content.x - x, child.dimensions.content.y - y);
                    if dx != 0.0 || dy != 0.0 {
                        for below in &mut child.children {
                            Self::shift_subtree(below, dx, dy);
                        }
                    }
                }
            }
            child.reanchor_fixed_boxes(holder);
        }
    }

    /// Offsets with percent values resolved against the containing block.
    /// Build-time transfer can only pre-resolve absolute lengths; percents
    /// (e.g. `left: -100%` off-canvas shimmer overlays) need the containing
    /// block, so they resolve here at apply time from the computed style.
    ///
    /// Viewport units and math functions resolve here too (and any length
    /// the transfer did not pre-resolve): the transfer drops them, so `top: -100vh` read as `auto` and linkedin's skip link
    /// (`.-top-[100vh]`, parked a viewport above the page until focused)
    /// sat at its static position over the header.
    pub(crate) fn resolved_offsets(&self, containing_block: &Dimensions) -> PositionOffsets {
        let resolve = |pre: Option<f32>, st: &Option<Length>, basis: f32| {
            pre.or(match st {
                Some(Length::Percent(p)) => Some(p / 100.0 * basis),
                Some(Length::Auto | Length::FitContent) | None => None,
                // Every other length, `px`/`em`/`rem` included: a box the
                // transfer did not pre-resolve (one built by layout's own
                // callers) took `top: 20px` for `auto` and `top: 2vw` for 20.
                Some(l) => Some(self.length_to_px(l, basis)),
            })
        };
        PositionOffsets {
            top: resolve(
                self.offsets.top,
                &self.style.top,
                containing_block.content.height,
            ),
            bottom: resolve(
                self.offsets.bottom,
                &self.style.bottom,
                containing_block.content.height,
            ),
            left: resolve(
                self.offsets.left,
                &self.style.left,
                containing_block.content.width,
            ),
            right: resolve(
                self.offsets.right,
                &self.style.right,
                containing_block.content.width,
            ),
        }
    }

    /// How far a `position: relative` box moves from its static position
    /// (CSS 2.1 section 9.4.3): `left` wins over `right` (LTR) and `top`
    /// over `bottom`; a percentage resolves against the containing block,
    /// and a percentage `top`/`bottom` against a containing block whose
    /// height is not definite counts as `auto`, as Chrome resolves it.
    pub(crate) fn relative_shift(
        &self,
        containing_block: &Dimensions,
        height_definite: bool,
    ) -> (f32, f32) {
        let o = self.resolved_offsets(containing_block);
        let pct = |l: &Option<Length>| matches!(l, Some(Length::Percent(_)));
        let top = if !height_definite && pct(&self.style.top) {
            None
        } else {
            o.top
        };
        let bottom = if !height_definite && pct(&self.style.bottom) {
            None
        } else {
            o.bottom
        };
        let dx = o.left.or(o.right.map(|r| -r)).unwrap_or(0.0);
        let dy = top.or(bottom.map(|b| -b)).unwrap_or(0.0);
        (dx, dy)
    }

    /// Apply every `position: relative` offset in this tree, once the whole
    /// layout is final (CSS 2.1 section 9.4.3): a relative box and its
    /// subtree move by `relative_shift` (an absolutely positioned
    /// descendant's containing block moves with it) and nothing else
    /// moves, so the flow its siblings were laid out in is untouched.
    ///
    /// This is a pass after layout, not a step inside it, because layout
    /// measures: a flex or grid container reads its items' extents, a line
    /// box reads its members, and a shift applied inside a pass was read
    /// back as content (a Top 10 row's titles re-wrapped at the width of
    /// the shifted rank numbers). After the root has laid out nothing
    /// measures again, so the offsets are only ever paint and geometry.
    /// `layout` (the root entry) runs it; layout's own callers lay out a
    /// child with `layout_with_definite_height`, which does not.
    ///
    /// The engine transfers `position: relative` as `Position::Static` (its
    /// positioned paint path is not ready for relative boxes), so the
    /// computed style is what says "relative", as the paint order and the
    /// display-list builder read it; a box whose layout position is itself
    /// `Relative` took its offsets in `apply_position_offsets` and is left
    /// alone here. A percentage resolves against the containing block: the
    /// parent's content box, or for a child of an inline box the inline's
    /// own containing block. A percentage `top`/`bottom` is `auto` when the
    /// child's percentage heights are (`percent_height_is_auto`, marked by
    /// the parent at layout), as Chrome resolves it.
    pub fn apply_relative_offsets(&mut self, containing_block: &Dimensions) {
        Self::shift_relative_subtree(self, containing_block);
    }

    pub(crate) fn shift_relative_subtree(b: &mut LayoutBox, containing_block: &Dimensions) {
        if b.position == Position::Static
            && b.style.position == rustkit_css::Position::Relative
            && !matches!(
                b.box_type,
                BoxType::Text(_) | BoxType::AnonymousBlock | BoxType::LineBreak
            )
        {
            let (dx, dy) = b.relative_shift(containing_block, !b.percent_height_is_auto);
            if dx != 0.0 || dy != 0.0 {
                Self::shift_subtree(b, dx, dy);
            }
        }
        let inner = if matches!(
            b.box_type,
            BoxType::Inline | BoxType::Text(_) | BoxType::LineBreak
        ) {
            containing_block.clone()
        } else {
            b.dimensions.clone()
        };
        for child in &mut b.children {
            Self::shift_relative_subtree(child, &inner);
        }
    }

    /// `flex::translate_subtree` that also carries a sticky box's recorded
    /// origin, so `reset_sticky_positions` puts it back where the offset
    /// left it, not at its static position.
    pub(crate) fn shift_subtree(b: &mut LayoutBox, dx: f32, dy: f32) {
        b.dimensions.content.x += dx;
        b.dimensions.content.y += dy;
        if let Some(sticky) = b.sticky_state.as_mut() {
            sticky.original_rect.x += dx;
            sticky.original_rect.y += dy;
            if let Some(stuck) = sticky.stuck_rect.as_mut() {
                stuck.x += dx;
                stuck.y += dy;
            }
        }
        for child in &mut b.children {
            Self::shift_subtree(child, dx, dy);
        }
    }

    /// Apply position offsets for positioned elements.
    pub(crate) fn apply_position_offsets(&mut self, containing_block: &Dimensions) {
        // Children are laid out at the pre-offset (flow) origin, then this
        // runs. A positioned box that MOVES must carry its already-placed
        // subtree with it: content coordinates are absolute, so shifting only
        // the box origin strands every descendant (text, nested boxes) at the
        // flow position. That is why `position:absolute; bottom:0` overlay
        // captions (image-gallery cards) laid out below the card and were
        // clipped by overflow:hidden, and why a relative offset moved a box
        // but left its text behind. Capture the origin, apply offsets, then
        // translate the subtree by the delta. Static/sticky produce no origin
        // change (sticky only records a threshold), so this is a no-op there.
        let (origin_x, origin_y) = (self.dimensions.content.x, self.dimensions.content.y);
        match self.position {
            Position::Static => {
                // No offsets applied
            }
            Position::Relative => {
                // Offset from normal flow position. The engine never builds
                // this arm (it transfers `position: relative` as `Static`
                // and `apply_relative_offsets` shifts the box after the
                // tree is laid out); layout's own callers do.
                let (dx, dy) =
                    self.relative_shift(containing_block, containing_block.content.height > 0.0);
                self.dimensions.content.x += dx;
                self.dimensions.content.y += dy;
            }
            Position::Absolute => {
                // Shares the full CSS2 §10.3.7/§10.6.4 implementation with
                // Fixed — including the both-offsets-set + auto-size stretch
                // (`inset: 0` filling the containing block). The old inline
                // arm here handled single offsets only, so every
                // `position:absolute; inset:0` overlay (settings' toggle
                // sliders) kept its intrinsic size instead of filling.
                self.apply_position_offsets_absolute(containing_block);
            }
            Position::Fixed => {
                FIXED_BOXES_PLACED.with(|n| n.set(n.get().wrapping_add(1)));
                // CSS2 §10.1: a fixed element's containing block is the
                // VIEWPORT, not the block that laid it out. Resolving
                // bottom:0 against the root's flow height painted
                // bottom-anchored elements mid-page (viewport-probe: y=280
                // in a 600px viewport whose content ended at 320). Falls
                // back to the passed block only when no viewport has been
                // set (bare unit trees).
                if self.viewport.0 > 0.0 && self.viewport.1 > 0.0 {
                    let viewport_cb = Dimensions {
                        content: Rect::new(0.0, 0.0, self.viewport.0, self.viewport.1),
                        ..Default::default()
                    };
                    self.apply_position_offsets_absolute(&viewport_cb);
                } else {
                    self.apply_position_offsets_absolute(containing_block);
                }
            }
            Position::Sticky => {
                // Sticky positioning: element stays in normal flow but can "stick"
                // when scrolled past its threshold.
                //
                // The offsets (top, left, etc.) define the sticky threshold, not
                // an initial offset like relative positioning.
                //
                // Store the original position and sticky offsets in StickyState.
                // The actual sticky adjustment happens during rendering based on scroll.
                let original_rect = self.dimensions.border_box();
                let sticky_offsets = StickyOffsets {
                    top: self.offsets.top,
                    right: self.offsets.right,
                    bottom: self.offsets.bottom,
                    left: self.offsets.left,
                };
                self.sticky_state = Some(StickyState::new(original_rect, sticky_offsets));
                // Position stays at normal flow - no offset applied during layout
            }
        }

        // Carry the already-laid-out subtree with a moved box origin (see the
        // note at the top of this fn). Only fires when the origin actually
        // changed, so static/sticky and unmoved relatives cost nothing.
        let (dx, dy) = (
            self.dimensions.content.x - origin_x,
            self.dimensions.content.y - origin_y,
        );
        if dx != 0.0 || dy != 0.0 {
            for child in &mut self.children {
                crate::flex::translate_subtree(child, dx, dy);
            }
        }
    }

    /// This box's inner (content-box) height when `height: auto` is made
    /// DEFINITE by opposite insets on an out-of-flow box, else `None`.
    ///
    /// CSS2 §10.6.4: for an absolutely positioned box with `height: auto`
    /// and neither `top` nor `bottom` auto, the used height is fixed by the
    /// constraint equation — it is as definite as a specified `height`, and
    /// it is the number every `inset: 0` overlay is built on. Nothing in the
    /// style carries it: `style.height` reads `Auto`, so every consumer that
    /// asks *style* whether the main size is definite answers "no" and falls
    /// back to sizing by content.
    ///
    /// It lives here, on `LayoutBox`, because the flex
    /// container path and `apply_position_offsets_absolute` must agree on
    /// the number to the last bit — two copies of this subtraction that
    /// drift apart are the defect class night 8 recorded.
    pub(crate) fn inset_definite_content_height(
        &self,
        containing_block: &Dimensions,
    ) -> Option<f32> {
        if !matches!(self.position, Position::Absolute | Position::Fixed) {
            return None;
        }
        if !matches!(self.style.height, Length::Auto) {
            return None;
        }
        let offsets = self.resolved_offsets(containing_block);
        let (top, bottom) = (offsets.top?, offsets.bottom?);
        Some(
            (containing_block.content.height
                - top
                - bottom
                - self.dimensions.margin.top
                - self.dimensions.margin.bottom
                - self.dimensions.border.top
                - self.dimensions.border_with_gutter().bottom
                - self.dimensions.padding.top
                - self.dimensions.padding.bottom)
                .max(0.0),
        )
    }

    /// Re-resolve an absolutely positioned box's offsets against its REAL
    /// containing block, carrying the already-laid-out subtree with it. The
    /// first pass positioned it against a stand-in whose height was the
    /// parent's flow cursor (static position); only `bottom`-anchored and
    /// `inset`-stretched boxes move here. `position: fixed` is untouched —
    /// its containing block is the viewport, not this parent.
    pub(crate) fn reanchor_absolute(&mut self, containing_block: &Dimensions) {
        if self.position != Position::Absolute {
            return;
        }
        let (origin_x, origin_y) = (self.dimensions.content.x, self.dimensions.content.y);
        let (origin_w, origin_h) = (
            self.dimensions.content.width,
            self.dimensions.content.height,
        );
        // CSS 2.1 §10.5: a percentage height resolves against the CONTAINING
        // BLOCK — for an out-of-flow box, the padding box this re-anchor is
        // handed. During flow layout the stand-in's `content.height` was the
        // parent's flow cursor (the static-position trick documented at both
        // `layout_block_children` call sites), so a percentage resolved
        // against "content laid out so far". chrome_rustkit's `.sidebar`
        // (`top: 84px; height: calc(100% - 84px)` in a 100px strip) read that
        // cursor as 84 and came out ZERO tall against Chrome's 16.
        //
        // Only the lengths that actually depend on the base are recomputed:
        // a `Px` height is already right, and an `auto` one is its content.
        // Set when the ratio below gives this box another width than the one
        // its children were laid out at: they are laid out again at it.
        let mut ratio_rewidth = false;
        if matches!(self.style.height, Length::Percent(_) | Length::Calc(_)) {
            // With an aspect-ratio the width follows that height: the flow
            // pass had no base and shrank it to its content (Chrome 148:
            // `height:50%; aspect-ratio:2` in a 200px positioned parent is
            // 200x100). The width goes first; the height is resolved after.
            if self.style.aspect_ratio.is_some() && matches!(self.box_type, BoxType::Block) {
                self.percent_height_is_auto = false;
                self.calculate_block_width_based(containing_block, Some(containing_block.content.height));
                ratio_rewidth = (self.dimensions.content.width - origin_w).abs() > 0.01;
            }
            self.calculate_block_height(Some(containing_block.content.height));
        }
        // A replaced box is sized by `layout_image_in`, not by
        // `calculate_block_height`, and on the flow path that ran with no
        // definite percent base (the stand-in's height is the parent's
        // cursor: `None`, or a stale cursor): `height: 100%` was `auto` and
        // the image took its natural ratio. This is the one place that holds
        // the real containing block, so the replaced sizing is re-run
        // against it: width against the padding-box width, height against
        // its height, decorations and `aspect-ratio` / min / max along with
        // them. The static position is kept (`layout_image_in` places the
        // box at the cursor it is handed); the offsets below move it.
        if let BoxType::Image {
            natural_width,
            natural_height,
            ..
        } = self.box_type
        {
            let cb = Dimensions {
                content: Rect::new(
                    containing_block.content.x,
                    containing_block.content.y,
                    containing_block.content.width,
                    0.0,
                ),
                ..Default::default()
            };
            self.layout_image_in(
                natural_width,
                natural_height,
                &cb,
                Some(containing_block.content.height),
            );
            self.dimensions.content.x = origin_x;
            self.dimensions.content.y = origin_y;
        }
        self.apply_position_offsets_absolute(containing_block);
        let (dx, dy) = (
            self.dimensions.content.x - origin_x,
            self.dimensions.content.y - origin_y,
        );
        if dx != 0.0 || dy != 0.0 {
            for child in &mut self.children {
                crate::flex::translate_subtree(child, dx, dy);
            }
        }
        // On the block path this is where an inset-stretched box's used height
        // FIRST becomes known: the child was laid out against a stand-in whose
        // height is the parent's flow cursor (the static-position trick), so
        // the containing block's real height was not available until now.
        //
        // A translate carries the subtree but does not re-justify it. A flex
        // container whose main size just changed has to redistribute its free
        // space, or `justify-content` keeps the answer it computed from the
        // cursor — `center` in a stand-in the size of its own content means no
        // free space at all, and every item stays packed against the start
        // edge. Passing the containing block as well keeps step 11d's
        // re-derivation on the same number.
        let mut relaid = false;
        // A flex or grid container whose width the ratio re-derived is laid
        // out again as itself (#1443 delta R1: through the block path its
        // flex row stacked); a plain block below.
        let plain_block = matches!(self.box_type, BoxType::Block | BoxType::AnonymousBlock)
            && !(self.style.display.is_flex() || self.style.display.is_grid() || self.style.display.is_table());
        if self.style.display.is_flex()
            && (ratio_rewidth || self.inset_definite_content_height(containing_block).is_some())
        {
            crate::flex::layout_flex_container_in(
                self,
                &self.dimensions.clone(),
                Some(containing_block),
            );
        } else if self.style.display.is_grid() && ratio_rewidth {
            grid::layout_grid_container(self, self.dimensions.content.width, self.dimensions.content.height);
        } else if (ratio_rewidth && plain_block) || self.needs_percent_relayout_after_reanchor(containing_block) {
            // (Also when the ratio re-derived a plain block's width: the
            // children were laid out at the flow pass's width, so a centred
            // line stayed at x=0 and text did not wrap; #1443 R1 nit 1.)
            // The block path has the same hole for percentages: the children
            // resolved `height: 100%` before this box had a height, so they
            // took the no-base fallback. `inset: 0` > `h-full` > `h-full`
            // (a video player's backdrop) drew as a 32px strip in an 800px
            // box where Chrome 148 fills the layer. The used height is known
            // now and definite (CSS2 §10.6.4, or a percentage of the real
            // containing block), so the children are laid out again against
            // it. This box keeps the height it was given.
            let height = self.dimensions.content.height;
            // Only when the children were laid out against another base: a
            // re-anchor that changes nothing (a parent re-anchoring its
            // children again, or a layer its parent already sized through
            // `abspos_cb_hint`) costs nothing (#1043 R1 nit 1).
            let width = self.dimensions.content.width;
            if self.children_laid_at.is_none_or(|(laid_width, base)| {
                (laid_width - width).abs() > 0.01 || (base - height).abs() > 0.01
            }) {
                self.mark_percent_height_bases(Some(height), containing_block);
                self.layout_block_children(Some(height));
                self.dimensions.content.height = height;
                self.children_laid_at = Some((width, height));
                relaid = true;
            }
        }

        // An `inset`-stretched box changes SIZE here, after its own children
        // were anchored to its pre-stretch box: a `bottom: 2px` knob inside
        // an `inset: 0` slider sat 22px above the slider (settings' toggles,
        // n46). Its abspos children are re-anchored to the new padding box.
        // The relayout above put its abspos children back on the stand-in.
        if relaid
            || self.dimensions.content.width != origin_w
            || self.dimensions.content.height != origin_h
        {
            self.reanchor_absolute_children();
        }
    }

    /// The content height an absolutely positioned box will be given against
    /// `containing_block` (a padding box): a percentage or `calc()` height of
    /// it, or opposite insets with `height: auto`. `None` otherwise (also for
    /// an `aspect-ratio` height, whose width is stretched only at the
    /// re-anchor).
    pub(crate) fn abspos_used_content_height(&self, containing_block: &Dimensions) -> Option<f32> {
        if self.position != Position::Absolute {
            return None;
        }
        match &self.style.height {
            Length::Percent(_) => {
                self.definite_content_height_for_children(containing_block.content.height, true)
            }
            Length::Calc(sum) if sum.percent != 0.0 => {
                self.definite_content_height_for_children(containing_block.content.height, true)
            }
            Length::Auto => self.inset_definite_content_height(containing_block),
            _ => None,
        }
    }

    /// Whether `reanchor_absolute` must lay this block's children out again:
    /// a plain block (not flex, grid, table or replaced) whose used height
    /// only became definite against its real containing block (opposite
    /// insets with `height: auto`, or a percentage / `calc()` height), with
    /// an in-flow child whose height, `min-height` or `max-height` carries a
    /// percentage. Anything else resolved nothing against the stand-in.
    fn needs_percent_relayout_after_reanchor(&self, containing_block: &Dimensions) -> bool {
        let has_percent = |l: &Length| match l {
            Length::Percent(_) => true,
            Length::Calc(sum) => sum.percent != 0.0,
            _ => false,
        };
        matches!(self.box_type, BoxType::Block | BoxType::AnonymousBlock)
            && !(self.style.display.is_flex()
                || self.style.display.is_grid()
                || self.style.display.is_table())
            && (has_percent(&self.style.height)
                || self.inset_definite_content_height(containing_block).is_some()
                // `aspect-ratio` with an auto height: the ratio of the
                // (stretched or specified) width (#1043 R1 nit 2).
                || (matches!(self.style.height, Length::Auto)
                    && self.style.aspect_ratio.is_some_and(|r| r > 0.0 && r.is_finite())))
            && self.children.iter().any(|c| {
                !matches!(c.position, Position::Absolute | Position::Fixed)
                    && (has_percent(&c.style.height)
                        || has_percent(&c.style.min_height)
                        || has_percent(&c.style.max_height))
            })
    }

    /// CSS 2.1 §10.1: the containing block of an absolutely positioned
    /// descendant is the PADDING box of its positioned ancestor. Expressed as
    /// a `Dimensions` whose content rect is that padding box, because
    /// `apply_position_offsets_absolute` reads `containing_block.content`.
    pub(crate) fn abspos_containing_block(&self) -> Dimensions {
        Dimensions {
            content: self.dimensions.padding_box(),
            ..Default::default()
        }
    }

    /// Re-anchor every absolutely positioned child against this box's FINAL
    /// padding box. Runs once this box's own size and position are settled —
    /// after its children laid out, its height resolved and its own offsets
    /// (including an `inset: 0` stretch) applied.
    ///
    /// During child layout an abspos child resolves `bottom:` against a
    /// stand-in whose height is the parent's flow cursor (its static
    /// position). The old re-anchor ran inside that loop and only when the
    /// parent's `height` was an absolute length, against the CONTENT box: a
    /// `bottom: 2px` knob inside an `inset: 0` slider (settings' toggles),
    /// inside any auto-height positioned box, or inside a padded one landed
    /// against the parent's top / short of the padding edge. Idempotent:
    /// offsets are recomputed absolutely, so a box the parent's own move
    /// already carried simply lands in the same place.
    pub(crate) fn reanchor_absolute_children(&mut self) {
        let cb = self.abspos_containing_block();
        // Only a containing block walks down through the static boxes under it, and its walk stops
        // at the next containing block: each box is walked once (#1765 R1, the deep-page cost). Any
        // other box re-anchors through static inlines only, as before; its containing block's own
        // walk, which runs after it, places what is under its static blocks.
        let deep = self.is_abspos_containing_block();
        for child in &mut self.children {
            child.reanchor_absolute(&cb);
            if deep {
                child.reanchor_absolute_in_flow(&cb);
            } else {
                child.reanchor_absolute_in_inline(&cb);
            }
        }
        // A flex container's out-of-flow children take their static
        // position as the sole flex item (Flexbox 1 §4.1). Step 13 placed
        // them with their pre-pass size, or never ran (only out-of-flow
        // children, so no lines); this box is final now, so place them
        // again in its final content box with their final size.
        if self.style.display.is_flex()
            && self.children.iter().any(|c| {
                matches!(
                    c.style.position,
                    rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
                )
            })
        {
            let content = self.dimensions.content;
            let (main, cross) = if self.style.flex_direction.is_row() {
                (content.width, content.height)
            } else {
                (content.height, content.width)
            };
            crate::flex::place_static_position_children(self, &cb, content, main, cross);
        }
    }

    /// An abspos box inside a non-positioned box (an inline, `<a><img
    /// style="position: absolute; width: 100%">`, or a block, `<div
    /// style="position: relative"><div><span style="position: absolute;
    /// left: 16px">`) has the nearest positioned ancestor's containing block,
    /// not that box's (CSS 2.1 §10.1): re-anchor it against `cb` too. The
    /// box's own layout anchored it to itself: ebay Live's thumbnails were 0
    /// wide (Chrome 148 245x375), and a Material text field's floating label
    /// sat 12px right of where Chrome puts it. A box that is a containing
    /// block itself (`is_abspos_containing_block`) is left alone: its own
    /// re-anchor covers what it holds.
    fn reanchor_absolute_in_flow(&mut self, cb: &Dimensions) {
        if self.is_abspos_containing_block() || matches!(self.box_type, BoxType::Image { .. }) {
            return;
        }
        for child in &mut self.children {
            child.reanchor_absolute(cb);
            child.reanchor_absolute_in_flow(cb);
        }
    }

    /// An abspos box inside a non-positioned inline (`<a><img style="position:
    /// absolute; width: 100%">`) under a box that is not a containing block:
    /// re-anchored against that box's `cb`, as develop did (ebay Live's
    /// thumbnails). The nearest containing block's `reanchor_absolute_in_flow`
    /// places it again when its turn comes.
    fn reanchor_absolute_in_inline(&mut self, cb: &Dimensions) {
        if !matches!(self.box_type, BoxType::Inline) || self.is_abspos_containing_block() {
            return;
        }
        for child in &mut self.children {
            child.reanchor_absolute(cb);
            child.reanchor_absolute_in_inline(cb);
        }
    }

    /// Whether this box is the containing block of its absolutely
    /// positioned descendants: positioned (by its style; `relative` is laid
    /// out as `Static`, see `transfer_positioning`), or any box that holds
    /// fixed boxes (`holds_fixed_boxes`: a transform or the `translate` /
    /// `rotate` / `scale` properties, `perspective`, `preserve-3d`, a filter,
    /// `will-change` naming one of those, `contain: layout | paint`; #1765 R1).
    pub(crate) fn is_abspos_containing_block(&self) -> bool {
        self.style.position != rustkit_css::Position::Static
            || !matches!(self.position, Position::Static)
            || self.holds_fixed_boxes()
    }

    /// Apply absolute positioning offsets.
    pub(crate) fn apply_position_offsets_absolute(&mut self, containing_block: &Dimensions) {
        let offsets = self.resolved_offsets(containing_block);
        let has_left = offsets.left.is_some();
        let has_right = offsets.right.is_some();
        let has_top = offsets.top.is_some();
        let has_bottom = offsets.bottom.is_some();
        // CSS 2.1 §10.3.8 / §10.6.5: an absolutely positioned REPLACED box
        // with `width: auto` or `height: auto` keeps its intrinsic size; both
        // offsets set is over-constrained and the end-side one is ignored.
        // Only a non-replaced box stretches between its two offsets.
        let replaced_image = matches!(self.box_type, BoxType::Image { .. });

        // Handle horizontal positioning
        if has_left && has_right {
            // When both left and right are set with width: auto, stretch to fill
            let left = offsets.left.unwrap();
            let right = offsets.right.unwrap();

            // Calculate stretched width if width is auto. A definite height
            // and an aspect-ratio give the width instead (Chrome 148:
            // `left:0; right:0; height:100px; aspect-ratio:2` is 200 wide, not
            // the 600 between the insets); that width was set with the box.
            let pb_w = self.dimensions.border.left
                + self.dimensions.border_with_gutter().right
                + self.dimensions.padding.left
                + self.dimensions.padding.right;
            let ratio_width = self
                .aspect_ratio_width_from_height(containing_block, Some(containing_block.content.height), pb_w)
                .is_some();
            if matches!(self.style.width, Length::Auto) && !replaced_image && !ratio_width {
                let available_width = containing_block.content.width
                    - left
                    - right
                    - self.dimensions.margin.left
                    - self.dimensions.margin.right
                    - self.dimensions.border.left
                    - self.dimensions.border_with_gutter().right
                    - self.dimensions.padding.left
                    - self.dimensions.padding.right;
                self.dimensions.content.width = available_width.max(0.0);
            }

            // Position from left
            self.dimensions.content.x = containing_block.content.x
                + left
                + self.dimensions.margin.left
                + self.dimensions.border.left
                + self.dimensions.padding.left;
        } else if let Some(left) = offsets.left {
            self.dimensions.content.x = containing_block.content.x
                + left
                + self.dimensions.margin.left
                + self.dimensions.border.left
                + self.dimensions.padding.left;
        } else if let Some(right) = offsets.right {
            self.dimensions.content.x = containing_block.content.right()
                - right
                - self.dimensions.margin.right
                - self.dimensions.border_with_gutter().right
                - self.dimensions.padding.right
                - self.dimensions.content.width;
        }

        // Handle vertical positioning
        if has_top && has_bottom {
            // When both top and bottom are set with height: auto, stretch to fill
            let top = offsets.top.unwrap();

            // Calculate stretched height if height is auto. The subtraction
            // lives in `inset_definite_content_height` so the flex container
            // path resolves the identical number.
            if !replaced_image {
                if let Some(available_height) =
                    self.inset_definite_content_height(containing_block)
                {
                    self.dimensions.content.height = available_height;
                }
            }

            // Position from top
            self.dimensions.content.y = containing_block.content.y
                + top
                + self.dimensions.margin.top
                + self.dimensions.border.top
                + self.dimensions.padding.top;
        } else if let Some(top) = offsets.top {
            self.dimensions.content.y = containing_block.content.y
                + top
                + self.dimensions.margin.top
                + self.dimensions.border.top
                + self.dimensions.padding.top;
        } else if let Some(bottom) = offsets.bottom {
            self.dimensions.content.y = containing_block.content.bottom()
                - bottom
                - self.dimensions.margin.bottom
                - self.dimensions.border_with_gutter().bottom
                - self.dimensions.padding.bottom
                - self.dimensions.content.height;
        }
    }
}
