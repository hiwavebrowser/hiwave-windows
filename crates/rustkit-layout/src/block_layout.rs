use crate::inline_layout::SeamEdge;
use crate::{
    count_layout_visit, count_margin_walk, establishes_bfc, flex, grid, incremental,
    is_inline_level_oof, is_margin_collapsible_through, layout_memo, line_advance, multicol,
    open_line_advance, should_collapse_with_first_child, should_collapse_with_last_child, table,
    BoxType, Dimensions, FloatContext, FloatExclusion, InlineFlow, LayoutBox,
    MarginCollapseContext, Position, Rect, FIXED_BOXES_PLACED,
};
use rustkit_css::{Clear, Float, Length, TextAlign};
use std::collections::HashMap;

/// Which sides a float has been placed on so far in a formatting context
/// (`collapses_through`): a `clear` can only take clearance from a float on
/// a side it clears.
/// What one walk decided about whether boxes collapse through (`LayoutBox::collapses_through_in`): by
/// box address and the floats before it. Lives for one walk over a tree it does not change.
type CollapseMemo = HashMap<(usize, FloatSides), bool>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct FloatSides {
    left: bool,
    right: bool,
}

impl FloatSides {
    fn of_context(floats: Option<&FloatContext>) -> Self {
        floats.map_or(Self::default(), |f| Self {
            left: !f.left_floats.is_empty(),
            right: !f.right_floats.is_empty(),
        })
    }

    fn add(&mut self, float: Float) {
        match float {
            Float::Left => self.left = true,
            Float::Right => self.right = true,
            Float::None => {}
        }
    }

    /// Whether `clear` may move a box past one of these floats.
    fn cleared_by(self, clear: rustkit_css::Clear) -> bool {
        match clear {
            rustkit_css::Clear::None => false,
            rustkit_css::Clear::Left => self.left,
            rustkit_css::Clear::Right => self.right,
            rustkit_css::Clear::Both => self.left || self.right,
        }
    }
}

impl LayoutBox {
    /// Perform layout with margin collapse context.
    /// The root entry the engine uses (an initial block formatting context
    /// whose sibling margins collapse); like `layout`, it ends with
    /// `apply_relative_offsets`. Layout's own callers use
    /// `layout_with_collapse_in`, which does not.
    pub fn layout_with_collapse(
        &mut self,
        containing_block: &Dimensions,
        margin_context: &mut MarginCollapseContext,
        float_context: &mut FloatContext,
    ) {
        layout_memo::bump_epoch();
        let fixed_before = FIXED_BOXES_PLACED.with(std::cell::Cell::get);
        self.layout_flow_box(containing_block, margin_context, float_context, None, false);
        self.apply_relative_offsets(containing_block);
        // Only a tree that placed a fixed box has one to place again.
        if FIXED_BOXES_PLACED.with(std::cell::Cell::get) != fixed_before {
            self.reanchor_fixed_boxes(None);
        }
        // The memo is per root layout: its snapshots must not stay on the tree (LAT21, R1 on #1073).
        if layout_memo::memo_mode() != layout_memo::MemoMode::Off {
            layout_memo::clear_memos(self);
        }
    }

    /// `layout_with_collapse`, plus the containing block's DEFINITE content
    /// height for percentage resolution (see
    /// `definite_content_height_for_children`). `None` keeps the historical
    /// behaviour: percentages read `containing_block.content.height`, which on
    /// the flow path is the parent's cursor.
    pub(crate) fn layout_with_collapse_in(
        &mut self,
        containing_block: &Dimensions,
        margin_context: &mut MarginCollapseContext,
        float_context: &mut FloatContext,
        percent_height_base: Option<f32>,
    ) {
        // Callers outside the single-pass block path (e.g. table cells,
        // inline wrapping and float clearance) may measure this box again.
        self.layout_flow_box(containing_block, margin_context, float_context, percent_height_base, true);
    }

    pub(crate) fn layout_flow_box(
        &mut self,
        containing_block: &Dimensions,
        margin_context: &mut MarginCollapseContext,
        float_context: &mut FloatContext,
        percent_height_base: Option<f32>,
        may_remeasure: bool,
    ) {
        incremental::count_visit();
        count_layout_visit();
        self.children_laid_at = None;
        // Handle clear property
        if self.clear != Clear::None {
            let clear_y = float_context.clear(self.clear);
            if clear_y > 0.0 {
                margin_context.reset();
            }
        }

        match &self.box_type {
            BoxType::Block | BoxType::AnonymousBlock => {
                self.layout_block_with_collapse(
                    containing_block,
                    margin_context,
                    float_context,
                    percent_height_base,
                    may_remeasure,
                );
            }
            BoxType::Inline => {
                self.layout_inline(containing_block);
            }
            BoxType::Text(text) => {
                self.layout_text(text.clone(), containing_block);
            }
            BoxType::Image {
                natural_width,
                natural_height,
                ..
            } => {
                self.layout_image_in(
                    *natural_width,
                    *natural_height,
                    containing_block,
                    percent_height_base,
                );
                // A block-level replaced box (`<video style="display:block">`) is a
                // block in the flow: its top margin collapses with the margins pending
                // before it, and its bottom margin stays pending for what follows, as
                // a block's do (`layout_block_with_collapse`). It is never empty, so
                // its own two margins never collapse through it (Chromium 148:
                // `float_margin_tests`, "video block h0"). `layout_image_in` placed it
                // one own top margin below the cursor; the collapsed margin replaces it.
                self.collapse_block_level_atomic_margins(margin_context);
            }
            BoxType::FormControl(ref control) => {
                self.layout_form_control(control.clone(), containing_block, percent_height_base);
                // A block-level form control's margins collapse as a block-level
                // replaced box's do (Chrome 148, row FORM-CONTROL-FLOAT-AVOID: an
                // `input` with margin-top 12 after margin-bottom 30 sits 30 below).
                self.collapse_block_level_atomic_margins(margin_context);
            }
            BoxType::LineBreak => {
                self.dimensions.content = Rect::new(
                    containing_block.content.x,
                    containing_block.content.y + containing_block.content.height,
                    0.0,
                    0.0,
                );
            }
        }

        // Handle float
        if self.float != Float::None {
            self.layout_float(containing_block, float_context, percent_height_base);
        }

        // Apply positioning offsets after normal layout
        self.apply_position_offsets(containing_block);
        // This box is final: anchor its abspos children to its padding box.
        self.reanchor_absolute_children();
    }

    /// The top margin of a block-level box laid out in one piece (a replaced box or a
    /// form control) collapses with the margins pending before it, and its bottom
    /// margin stays pending for what follows. Its layout placed it one own top margin
    /// below the cursor; the collapsed margin replaces that. An inline-level one is left.
    pub(crate) fn collapse_block_level_atomic_margins(&mut self, margin_context: &mut MarginCollapseContext) {
        if matches!(self.style.display, rustkit_css::Display::Inline) || self.style.display.is_atomic_inline() {
            return;
        }
        let top = self.dimensions.margin.top;
        if !std::mem::take(&mut margin_context.first_child_top_adjoined) {
            margin_context.add_margin(top);
        }
        let collapsed = margin_context.resolve();
        let dy = collapsed - top;
        self.dimensions.content.y += dy;
        // A media element's controls move with its box (`layout_replaced_overlay`).
        if matches!(self.box_type, BoxType::Image { .. }) {
            for child in &mut self.children {
                Self::shift_subtree(child, 0.0, dy);
            }
        }
        margin_context.reset();
        margin_context.add_margin(self.dimensions.margin.bottom);
    }

    /// Layout a block-level box with an explicit definite height for percentage resolution.
    pub(crate) fn layout_block_with_definite_height(
        &mut self,
        containing_block: &Dimensions,
        definite_height: Option<f32>,
    ) {
        tracing::trace!(
            containing_width = containing_block.content.width,
            definite_height = definite_height.unwrap_or(f32::NAN),
            "layout_block_with_definite_height called"
        );

        // Calculate width first (depends on containing block; a percentage
        // height's base matters only to an aspect-ratio width)
        self.calculate_block_width_based(containing_block, definite_height);

        tracing::trace!(
            calculated_width = self.dimensions.content.width,
            "After calculate_block_width"
        );

        // Position the box
        self.calculate_block_position(containing_block);

        // Layout children. Percentage-height children resolve against THIS
        // box's height when it is definite (CSS 2.1 §10.5); the containing
        // block they are handed carries the flow cursor instead.
        let mut definite_for_children =
            self.definite_content_height_for_children(
                definite_height.unwrap_or(0.0),
                definite_height.is_some(),
            );
        // An abspos box whose parent handed it its real containing block:
        // the height its re-anchor will give it is known now.
        if let Some(cb) = self.abspos_cb_hint.take() {
            if definite_for_children.is_none() {
                definite_for_children = self.abspos_used_content_height(&Dimensions {
                    content: cb,
                    ..Default::default()
                });
            }
        }
        self.mark_percent_height_bases(definite_for_children, containing_block);
        self.layout_block_children(definite_for_children);
        self.children_laid_at = definite_for_children.map(|h| (self.dimensions.content.width, h));

        // Height depends on children - use definite_height for percentage resolution
        self.calculate_block_height(definite_height);
    }

    /// Layout a block-level box with margin collapse.
    pub(crate) fn layout_block_with_collapse(
        &mut self,
        containing_block: &Dimensions,
        margin_context: &mut MarginCollapseContext,
        float_context: &mut FloatContext,
        percent_height_base: Option<f32>,
        may_remeasure: bool,
    ) {
        // Calculate width first (depends on containing block; a percentage
        // height's base matters only to an aspect-ratio width)
        self.calculate_block_width_based(containing_block, percent_height_base);

        // Calculate margin/padding/border
        self.calculate_block_vertical_box_model(containing_block);

        // CSS 2.1 §8.3.1 parent/first-child through-collapse. A box whose top
        // edge is open (no border-top, no padding-top, not a formatting root)
        // adjoins its first in-flow block child's top margin — recursively,
        // down the chain of open first children — with its own top margin
        // and the previous sibling's bottom margin, ABOVE its border box.
        // Before this, `.title{margin-bottom:10px}` followed by a plain
        // wrapper whose first child had `margin-top:4px` laid the wrapper's
        // child at 10 + 4 where Chrome puts it at max(10, 4): every
        // unpadded wrapper on css-selectors carried a +4 (and +8 for the
        // wrapper-in-wrapper), and every later section rode on it.
        let in_flow = !matches!(self.position, Position::Absolute | Position::Fixed)
            && self.float == Float::None;
        let is_formatting_root = margin_context.children_are_formatting_roots
            || establishes_bfc(&self.style, self.float);
        // Whether a float is already placed in this box's formatting
        // context: a `clear` inside it may then take clearance and give it
        // height (see `collapses_through`). Read before the children take
        // the floats.
        let floats_before = FloatSides::of_context(self.context_floats.as_ref());
        let top_chain = if is_formatting_root {
            Vec::new()
        } else {
            self.first_child_top_margin_chain(floats_before)
        };
        // The parent already adjoined this box's whole chain (its own top
        // margin included) into the parent's context: contribute nothing.
        let top_adjoined_by_parent =
            in_flow && std::mem::take(&mut margin_context.first_child_top_adjoined);
        if !top_adjoined_by_parent {
            margin_context.add_margin(self.dimensions.margin.top);
            for m in &top_chain {
                margin_context.add_margin(*m);
            }
        }
        let collapsed_margin = margin_context.resolve();

        // Position the box with collapsed margin
        self.dimensions.content.x = containing_block.content.x
            + self.dimensions.margin.left
            + self.dimensions.border.left
            + self.dimensions.padding.left;

        self.dimensions.content.y = containing_block.content.y
            + containing_block.content.height
            + collapsed_margin
            + self.dimensions.border.top
            + self.dimensions.padding.top;

        // Children start with a fresh margin context: this box consumed the
        // pending margin when it positioned itself above, so passing the
        // parent context down would re-apply an already-materialized margin
        // to the first child (double count). The through-collapse edges ride
        // on the flags instead: the first in-flow block child skips its top
        // margin when it was adjoined above, and the last child's bottom
        // margin stays pending when this box's bottom edge is open.
        // Knowable now, before any child flows: this box's own height when it
        // does not depend on its children. Children resolve percentage heights
        // against it (CSS 2.1 §10.5); `None` leaves them on the old path.
        let mut definite_for_children =
            self.definite_content_height_for_children(
                percent_height_base.unwrap_or(containing_block.content.height),
                percent_height_base.is_some(),
            );
        // As in `layout_block_with_definite_height`: an abspos box handed
        // its real containing block knows its used height now.
        if let Some(cb) = self.abspos_cb_hint.take() {
            if definite_for_children.is_none() {
                definite_for_children = self.abspos_used_content_height(&Dimensions {
                    content: cb,
                    ..Default::default()
                });
            }
        }
        self.mark_percent_height_bases(definite_for_children, containing_block);

        let mut child_margin_context = MarginCollapseContext::new();
        child_margin_context.children_are_formatting_roots =
            self.style.display.is_flex() || self.style.display.is_grid();
        child_margin_context.first_child_top_adjoined = !top_chain.is_empty();
        child_margin_context.last_child_collapses_through = !is_formatting_root
            && should_collapse_with_last_child(
                &self.style,
                self.float,
                self.dimensions.border_with_gutter().bottom,
                self.dimensions.padding.bottom,
            );

        // Check for flex or grid container - these have special child layout
        if self.style.display.is_flex() {
            // For flex containers, layout children normally first to get their intrinsic sizes
            self.layout_block_children_with_collapse(
                &mut child_margin_context,
                float_context,
                definite_for_children,
            );
            // Then apply flex layout algorithm. See the sibling call in
            // `layout_with_definite_height` for why no containing block goes
            // over from here. A percentage height resolved above is the
            // column's definite main size; style alone cannot say so.
            match definite_for_children {
                Some(h) if flex::has_percentage(&self.style.height) => {
                    flex::layout_flex_container_at_resolved_percent_height(self, h)
                }
                // An auto-height column's `min-height: <percentage>` floor
                // against a definite containing block (css-flexbox-1 §9.2
                // step 4): its items flex into the clamped size.
                _ => match percent_height_base.filter(|_| {
                    !self.style.flex_direction.is_row() && matches!(self.style.height, Length::Auto)
                }) {
                    Some(base) => match flex::percent_min_inner_main_size(self, base) {
                        Some(min) => flex::layout_flex_container_with_percent_min_height(self, min),
                        None => flex::layout_flex_container(self, &self.dimensions.clone()),
                    },
                    None => flex::layout_flex_container(self, &self.dimensions.clone()),
                },
            }
        } else if self.style.display.is_grid() {
            // For grid containers, layout children normally first
            self.layout_block_children_with_collapse(
                &mut child_margin_context,
                float_context,
                definite_for_children,
            );
            // Then apply grid layout algorithm, at the height a percentage
            // resolved to above (or none: it behaves as `auto`).
            grid::layout_grid_container_at_percent_height(
                self,
                self.dimensions.content.width,
                self.dimensions.content.height,
                definite_for_children,
            );
        } else if let Some(cols) =
            multicol::column_geometry(&self.style, self.dimensions.content.width)
        {
            // Multi-column: the children flow at the column width, then
            // balance over the columns (see multicol).
            let full_width = self.dimensions.content.width;
            self.dimensions.content.width = cols.width;
            self.layout_block_children_with_collapse(
                &mut child_margin_context,
                float_context,
                definite_for_children,
            );
            self.dimensions.content.width = full_width;
            multicol::balance_columns(self, &cols);
        } else {
            // A root block and its ordinary in-flow descendants run once.
            // Snapshotting every subtree here repeatedly copies the same
            // descendants at each depth, with no second visit to reuse them.
            // Flex/grid prepasses above and their item passes still memoise.
            if may_remeasure {
                self.layout_block_children_with_collapse(
                    &mut child_margin_context,
                    float_context,
                    definite_for_children,
                );
            } else {
                self.layout_block_children_with_collapse_run(
                    &mut child_margin_context,
                    float_context,
                    definite_for_children,
                    false,
                );
            }
            self.children_laid_at =
                definite_for_children.map(|h| (self.dimensions.content.width, h));
        }

        // Height depends on children
        self.calculate_block_height(percent_height_base.or_else(|| {
            (containing_block.content.height > 0.0).then_some(containing_block.content.height)
        }));

        // An empty block: its margins and whatever is pending collapse as one,
        // with the next box's too. When the parent's chain already took them,
        // the next in-flow block's top margin is in that chain as well.
        if in_flow
            && !is_formatting_root
            && self.dimensions.content.height <= 0.0
            && self.collapses_through(self.dimensions.content.width, floats_before)
        {
            if top_adjoined_by_parent && !floats_before.cleared_by(self.style.clear) {
                margin_context.first_child_top_adjoined = true;
            } else {
                margin_context.add_margin(self.dimensions.margin.bottom);
            }
            margin_context.child_collapsed_through = true;
            return;
        }

        // Reset margin context for next sibling, add bottom margin — and the
        // last child's bottom margin that collapsed through our open bottom
        // edge (it was left pending by layout_block_children_with_collapse).
        margin_context.reset();
        margin_context.add_margin(self.dimensions.margin.bottom);
        if child_margin_context.last_child_collapses_through {
            margin_context.absorb(&child_margin_context);
        }
    }

    /// CSS 2.1 §8.3.1: a block whose own margins adjoin: no height, border,
    /// padding or formatting context, and no in-flow content but blocks of the
    /// same kind. `width` is the percentage base, as in
    /// `first_child_top_margin_chain`.
    ///
    /// Decided before layout (the top margin chain needs it), so it has to
    /// agree with the height layout gives: an `aspect-ratio` box has height,
    /// and so may a box with a `clear` anywhere inside it once a float comes
    /// before that `clear`, in this box or earlier in the formatting context
    /// (`floats_before`). Neither collapses through here. A `clear` with no
    /// float before it, an empty clearfix, still does.
    pub(crate) fn collapses_through(&self, width: f32, floats_before: FloatSides) -> bool {
        self.collapses_through_in(width, floats_before, &mut CollapseMemo::new())
    }

    /// `collapses_through`, with what was decided about the boxes below in `memo` (one walk of one tree:
    /// boxes by address, with the floats before them; the width is the walk's). A chain of nested blocks
    /// asks about the same boxes at every level: each is decided once.
    pub(crate) fn collapses_through_in(&self, width: f32, floats_before: FloatSides, memo: &mut CollapseMemo) -> bool {
        let key = (self as *const LayoutBox as usize, floats_before);
        if let Some(&known) = memo.get(&key) {
            return known;
        }
        let through = self.collapses_through_uncached(width, floats_before, memo);
        memo.insert(key, through);
        through
    }

    pub(crate) fn collapses_through_uncached(&self, width: f32, floats_before: FloatSides, memo: &mut CollapseMemo) -> bool {
        count_margin_walk();
        matches!(self.box_type, BoxType::Block)
            && self.style.display != rustkit_css::Display::Inline
            && !self.style.display.is_atomic_inline()
            && !matches!(self.position, Position::Absolute | Position::Fixed)
            && !self.is_own_context_for_collapse()
            && !self.style.aspect_ratio.is_some_and(|r| r.is_finite() && r > 0.0)
            && is_margin_collapsible_through(
                &self.style,
                self.float,
                false,
                self.length_to_px(&self.style.border_top_width, width),
                self.length_to_px(&self.style.border_bottom_width, width),
                self.length_to_px(&self.style.padding_top, width),
                self.length_to_px(&self.style.padding_bottom, width),
                false,
            )
            && {
                let mut floats_before = floats_before;
                self.children.iter().all(|c| {
                    if !c.is_in_flow_child() {
                        floats_before.add(c.float);
                        return true;
                    }
                    let through = !floats_before.cleared_by(c.style.clear)
                        && c.collapses_through_in(width, floats_before, memo);
                    // `all` stops at the first that does not: its floats are not needed then.
                    if through {
                        c.holds_float(&mut floats_before);
                    }
                    through
                })
            }
    }

    /// Boxes Chromium 143 never collapses margins through, that
    /// `establishes_bfc` does not know: `flow-root`, `contain` with layout or
    /// paint (`contain_holds_fixed`), `content-visibility: auto | hidden`
    /// (they imply layout and paint containment), a size `container-type`, a declared vertical `writing-mode`
    /// (an orthogonal flow), `hr` (`overflow: hidden` in Chromium's UA sheet),
    /// `fieldset`, `details` (its summary line), and replaced elements.
    /// Only collapse-through reads this; `establishes_bfc` is unchanged.
    pub(crate) fn is_own_context_for_collapse(&self) -> bool {
        let s = &self.style;
        s.display_modifier == rustkit_css::DisplayModifier::FlowRoot
            || s.contain_holds_fixed
            || s.stacks & rustkit_css::STACKS_CONTENT_VISIBILITY != 0
            || s.container_type != rustkit_css::ContainerType::Normal
            || s.writing_mode_declared
            || self.identity.as_ref().is_some_and(|id| {
                matches!(
                    id.tag.as_str(),
                    "hr" | "fieldset"
                        | "details"
                        | "iframe"
                        | "canvas"
                        | "video"
                        | "audio"
                        | "object"
                        | "embed"
                        | "img"
                        | "svg"
                        | "input"
                        | "textarea"
                        | "select"
                        | "button"
                        | "progress"
                        | "meter"
                )
            })
    }

    /// Adds the sides of the floats in this box, and in any non-root box
    /// inside it, to `sides`.
    pub(crate) fn holds_float(&self, sides: &mut FloatSides) {
        count_margin_walk();
        for c in &self.children {
            sides.add(c.float);
            if c.float == Float::None && !establishes_bfc(&c.style, c.float) {
                c.holds_float(sides);
            }
        }
    }

    pub(crate) fn is_in_flow_child(&self) -> bool {
        !matches!(self.position, Position::Absolute | Position::Fixed) && self.float == Float::None
    }

    /// Every margin of a box that `collapses_through`, in order.
    pub(crate) fn through_margins(&self, width: f32, out: &mut Vec<f32>) {
        out.push(self.length_to_px(&self.style.margin_top, width));
        for c in self.children.iter().filter(|c| c.is_in_flow_child()) {
            c.through_margins(width, out);
        }
        out.push(self.length_to_px(&self.style.margin_bottom, width));
    }

    /// CSS 2.1 §8.3.1: the top margins that collapse THROUGH this box's top
    /// edge — its first in-flow block child's top margin, then that child's
    /// first in-flow block child's, ... — as long as each edge on the way is
    /// open (no border-top / padding-top, not a formatting root) and no line
    /// box or float intervenes. Empty when this box's own top edge is closed.
    /// Percentage margins resolve against this box's content width (the
    /// deeper widths are not laid out yet — ledgered approximation).
    pub(crate) fn first_child_top_margin_chain(&self, floats_before: FloatSides) -> Vec<f32> {
        let width = self.dimensions.content.width;
        let mut chain = Vec::new();
        let mut node = self;
        let mut float_before = floats_before;
        let mut memo = CollapseMemo::new();
        loop {
            let border_top = node.length_to_px(&node.style.border_top_width, width);
            let padding_top = node.length_to_px(&node.style.padding_top, width);
            if !should_collapse_with_first_child(&node.style, node.float, border_top, padding_top) {
                break;
            }
            // First in-flow child: out-of-flow boxes are skipped; anything
            // inline-level opens a line box and ends the chain. An empty block
            // adds its margins and the chain carries on to the next one.
            // Not past a `clear`: clearance may yet part it from what follows.
            // A `clear` box after a float is moved by clearance, which
            // parts its top margin from the chain.
            let mut first = None;
            for c in &node.children {
                if !c.is_in_flow_child() {
                    float_before.add(c.float);
                    continue;
                }
                // A `clear` with no float on its side before it gets no
                // clearance: the chain walks past it as past any empty box.
                if !c.collapses_through_in(width, float_before, &mut memo)
                    || float_before.cleared_by(c.style.clear)
                {
                    first = Some(c);
                    break;
                }
                c.holds_float(&mut float_before);
                c.through_margins(width, &mut chain);
            }
            let Some(child) = first else { break };
            if float_before.cleared_by(child.style.clear) {
                break;
            }
            // A block-level replaced box (`<img style="display:block">`) adjoins its top
            // margin and ends the chain: nothing is inside it (Chromium 148).
            if matches!(child.box_type, BoxType::Image { .. } | BoxType::FormControl(_))
                && !matches!(child.style.display, rustkit_css::Display::Inline)
                && !child.style.display.is_atomic_inline()
            {
                chain.push(child.length_to_px(&child.style.margin_top, width));
                break;
            }
            if !matches!(child.box_type, BoxType::Block | BoxType::AnonymousBlock)
                || child.style.display.is_atomic_inline()
            {
                break;
            }
            chain.push(child.length_to_px(&child.style.margin_top, width));
            // A child that is itself a formatting root still adjoins its own
            // margin, but nothing collapses through IT.
            if establishes_bfc(&child.style, child.float) {
                break;
            }
            node = child;
        }
        chain
    }

    /// Calculate vertical box model values (margin, border, padding).
    pub(crate) fn calculate_block_vertical_box_model(&mut self, containing_block: &Dimensions) {
        let style = &self.style;

        self.dimensions.margin.top =
            self.length_to_px(&style.margin_top, containing_block.content.width);
        self.dimensions.margin.bottom =
            self.length_to_px(&style.margin_bottom, containing_block.content.width);
        self.dimensions.border.top =
            self.length_to_px(&style.border_top_width, containing_block.content.width);
        self.dimensions.border.bottom =
            self.length_to_px(&style.border_bottom_width, containing_block.content.width);
        self.dimensions.scrollbar.bottom = self.scrollbar_reserve().1;
        self.dimensions.padding.top =
            self.length_to_px(&style.padding_top, containing_block.content.width);
        self.dimensions.padding.bottom =
            self.length_to_px(&style.padding_bottom, containing_block.content.width);
    }

    /// Layout a floated box.
    /// `percent_height_base` is the containing block's definite height, as
    /// the caller resolved it for this box; `containing_block.content.height`
    /// is only the parent's flow cursor here (CH2.B16).
    pub(crate) fn layout_float(
        &mut self,
        containing_block: &Dimensions,
        float_context: &mut FloatContext,
        percent_height_base: Option<f32>,
    ) {
        let laid_out_at = (self.dimensions.content.x, self.dimensions.content.y);
        // Calculate dimensions (the base gives a percentage-height aspect-ratio width)
        self.calculate_block_width_based(containing_block, percent_height_base);
        self.calculate_block_vertical_box_model(containing_block);

        // Find position based on float type
        let (left_edge, right_edge) = float_context.available_width(
            containing_block.content.y + containing_block.content.height,
            containing_block.content.width,
        );

        let box_width = self.dimensions.margin_box().width;

        match self.float {
            Float::Left => {
                self.dimensions.content.x = containing_block.content.x
                    + left_edge
                    + self.dimensions.margin.left
                    + self.dimensions.border.left
                    + self.dimensions.padding.left;

                float_context.add_left(self.dimensions.margin_box());
            }
            Float::Right => {
                self.dimensions.content.x = containing_block.content.x + right_edge - box_width
                    + self.dimensions.margin.left
                    + self.dimensions.border.left
                    + self.dimensions.padding.left;

                float_context.add_right(self.dimensions.margin_box());
            }
            Float::None => {}
        }

        self.dimensions.content.y = containing_block.content.y
            + containing_block.content.height
            + self.dimensions.margin.top
            + self.dimensions.border.top
            + self.dimensions.padding.top;

        // A flex container was laid out as one by the pass that called this
        // (at the same width: `calculate_block_width` is the same call);
        // only its place changed. Re-flowing its items with the block pass
        // below stacked them at the float's start edge, one under the other
        // (`float: left; display: flex` with 100px and 300px items; Chromium
        // 148 puts them side by side). Carry the laid-out items to the
        // float's place instead.
        if self.style.display.is_flex() {
            let (dx, dy) = (
                self.dimensions.content.x - laid_out_at.0,
                self.dimensions.content.y - laid_out_at.1,
            );
            if dx != 0.0 || dy != 0.0 {
                for child in &mut self.children {
                    crate::flex::translate_subtree(child, dx, dy);
                }
            }
            return;
        }

        // Layout children. A percentage height resolves against the
        // containing block's definite height (`percent_height_base`), exactly
        // as the block path does. The flow cursor is not a height: with it
        // the first float of a box (cursor 0) fell back to the viewport, so
        // `height: 50%` in a 200px parent was 300 at a 600px viewport (CH2.B16).
        let definite_for_children = self.definite_content_height_for_children(
            percent_height_base.unwrap_or(containing_block.content.height),
            percent_height_base.is_some(),
        );
        self.layout_block_children(definite_for_children);
        self.calculate_block_height(percent_height_base.or_else(|| {
            (containing_block.content.height > 0.0).then_some(containing_block.content.height)
        }));
        // A floated grid container is still one: the pass above re-flowed
        // its items as blocks, one under the other, at the float's width
        // (GR1: `float: left; display: grid; grid-template-columns: 100px
        // 300px` stacked both items at x 0, Chromium 148 puts them side by
        // side). Lay its grid out again in the float's final box, as the
        // in-flow path does.
        if self.style.display.is_grid() {
            grid::layout_grid_container_at_percent_height(
                self,
                self.dimensions.content.width,
                self.dimensions.content.height,
                definite_for_children,
            );
        }
    }

    /// content-box coordinates of `container`. Returns the float's top.
    pub(crate) fn place_float(
        child: &mut LayoutBox,
        floats: &mut FloatContext,
        container: &Dimensions,
        start_y: f32,
    ) -> f32 {
        let mb = child.dimensions.margin_box();
        // CSS 2.1 §9.5.2: a float with `clear` goes below the floats it clears.
        let start_y = if child.clear == Clear::None {
            start_y
        } else {
            start_y.max(floats.clear(child.clear))
        };
        let (fx, fy) = floats.find_float_position(
            child.float,
            mb.width,
            mb.height,
            start_y,
            container.content.width,
        );
        crate::flex::translate_subtree(
            child,
            container.content.x + fx - mb.x,
            container.content.y + fy - mb.y,
        );
        let placed = Rect::new(fx, fy, mb.width, mb.height);
        if child.float == Float::Left {
            floats.add_left(placed);
        } else {
            floats.add_right(placed);
        }
        fy
    }

    /// CSS 2.1 §9.5.2: a box with `clear` has its border edge put below
    /// the floats it clears. Called after the box is laid out at the flow
    /// cursor; moves it down if it would start beside one. Returns the
    /// shift applied.
    pub(crate) fn apply_clearance(child: &mut LayoutBox, floats: &mut FloatContext, container_y: f32) -> f32 {
        if child.clear == Clear::None || floats.is_empty() {
            return 0.0;
        }
        let clear_y = container_y + floats.clear(child.clear);
        let top = child.dimensions.border_box().y;
        if top < clear_y {
            crate::flex::translate_subtree(child, 0.0, clear_y - top);
            clear_y - top
        } else {
            0.0
        }
    }

    /// How far `apply_clearance` would move `child` (0 when it clears
    /// nothing), without moving it.
    pub(crate) fn clearance_shift(child: &LayoutBox, floats: &FloatContext, container_y: f32) -> f32 {
        if child.clear == Clear::None || floats.is_empty() {
            return 0.0;
        }
        let bottoms =
            |v: &Vec<FloatExclusion>| v.iter().map(|f| f.rect.bottom()).fold(0.0, f32::max);
        let cleared = match child.clear {
            Clear::Left => bottoms(&floats.left_floats),
            Clear::Right => bottoms(&floats.right_floats),
            _ => bottoms(&floats.left_floats).max(bottoms(&floats.right_floats)),
        };
        (container_y + cleared - child.dimensions.border_box().y).max(0.0)
    }

    /// CSS 2.1 §9.4.1 / §9.5: an in-flow block child that does not establish
    /// a formatting context shares its parent's, so the floats placed so far
    /// (`floats`, in `parent`'s content coordinates) reach its line boxes.
    /// Returns them in page coordinates for `context_floats`, or `None` for
    /// a child that does not share the context.
    pub(crate) fn shared_floats(
        child: &LayoutBox,
        hands_floats_down: bool,
        floats: &FloatContext,
        parent: &Dimensions,
    ) -> Option<FloatContext> {
        let shares = hands_floats_down
            && matches!(child.box_type, BoxType::Block | BoxType::AnonymousBlock)
            && !child.style.display.is_atomic_inline()
            && !crate::margin_collapse::establishes_bfc(&child.style, child.float);
        shares.then(|| floats.translated(parent.content.x, parent.content.y))
    }

    /// The band (see `FloatContext::line_band`) of the first line at or
    /// below `*y` where a box `width` wide fits beside the floats, moving
    /// `*y` down to the next float edge until it does or no float remains
    /// (CSS 2.1 §9.5: a line box too narrow for its content shifts down).
    pub(crate) fn fitting_band(
        floats: &FloatContext,
        y: &mut f32,
        width: f32,
        band_h: f32,
        container_width: f32,
    ) -> (f32, f32) {
        let mut band = floats.line_band(*y, band_h, container_width);
        while band.1 < width - 0.01 && band.1 < container_width {
            let next = floats.next_clear_y_after(*y);
            if next <= *y {
                break;
            }
            *y = next;
            band = floats.line_band(*y, band_h, container_width);
        }
        band
    }

    /// See `is_inline_level_oof`: the boxes of `inline_oof` that no recorded
    /// line holds are aligned as an empty line of the band they were placed
    /// in.
    pub(crate) fn align_lone_inline_oof(
        children: &mut [LayoutBox],
        inline_oof: &[(usize, f32)],
        line_ranges: &[(usize, usize)],
        text_align: TextAlign,
    ) {
        for &(i, band_width) in inline_oof {
            if line_ranges.iter().any(|&(start, end)| start <= i && i < end) {
                continue;
            }
            let dx = match text_align {
                TextAlign::Right => band_width.max(0.0),
                TextAlign::Center => (band_width / 2.0).max(0.0),
                TextAlign::Left | TextAlign::Justify => 0.0,
            };
            if dx > 0.0 {
                crate::flex::translate_subtree(&mut children[i], dx, 0.0);
            }
        }
    }

    /// Move the content already on a line right by `dx` (a left float was
    /// placed on it). A run split over several lines moves only its last
    /// line, the one on this line box; floats and positioned boxes stay,
    /// except an abspos box that was inline-level (`is_inline_level_oof`).
    pub(crate) fn shift_line_content(children: &mut [LayoutBox], dx: f32) {
        for sib in children {
            if sib.float != Float::None
                || (matches!(sib.position, Position::Absolute | Position::Fixed)
                    && !is_inline_level_oof(sib))
            {
                continue;
            }
            if sib.text_flow_first_offset.is_some() {
                if let Some(last) = sib.text_lines.as_mut().and_then(|t| t.last_mut()) {
                    last.x_offset += dx;
                    continue;
                }
            }
            crate::flex::translate_subtree(sib, dx, 0.0);
        }
    }

    /// CSS 2.1 §9.5: an in-flow box whose border box must not overlap the margin
    /// box of a float in its formatting context: a block-level replaced element, a
    /// table, or a block that establishes a new block formatting context (including
    /// `display: flow-root`, which `establishes_bfc` leaves to collapse-through).
    /// Block-level form controls and `fieldset` avoid floats too (row
    /// FORM-CONTROL-FLOAT-AVOID): Chrome 148 lays them out as their own formatting
    /// context, like replaced boxes.
    pub(crate) fn avoids_floats(child: &LayoutBox) -> bool {
        if child.float != Float::None || matches!(child.position, Position::Absolute | Position::Fixed) {
            return false;
        }
        match child.box_type {
            BoxType::Image { .. } | BoxType::FormControl(_) => {
                !matches!(child.style.display, rustkit_css::Display::Inline)
                    && !child.style.display.is_atomic_inline()
            }
            BoxType::Block => {
                crate::margin_collapse::establishes_bfc(&child.style, child.float)
                    || child.style.display_modifier == rustkit_css::DisplayModifier::FlowRoot
                    || child.identity.as_ref().is_some_and(|id| {
                        matches!(id.tag.as_str(), "fieldset" | "input" | "select" | "textarea" | "button")
                    })
            }
            _ => false,
        }
    }

    /// CSS 2.1 §9.5 (row REPLACED-FLOAT-AVOID): after `child` is laid out at the flow
    /// cursor (and cleared), put its border box where it overlaps no float of
    /// `floats`: down to the first band, over its whole height, at least as wide as
    /// its border box, then at the start of that band. Its own margins may lie over a
    /// float: a fixed start margin places the border box no earlier than it would sit
    /// with no float (Chrome 148: `margin-left: 20px` beside a 100px float sits at
    /// 100), and an auto start margin takes what the band leaves. Returns the
    /// vertical shift.
    pub(crate) fn place_beside_floats(child: &mut LayoutBox, floats: &FloatContext, container: &Dimensions) -> f32 {
        if floats.is_empty() || !Self::avoids_floats(child) {
            return 0.0;
        }
        let content = container.content;
        let bb = child.dimensions.border_box();
        let mut y = bb.y - content.y;
        let (left, band) = Self::fitting_band(floats, &mut y, bb.width, bb.height.max(1.0), content.width);
        let dy = y - (bb.y - content.y);
        let margin = child.dimensions.margin;
        let auto_start = matches!(child.style.margin_left, Length::Auto);
        let auto_end = matches!(child.style.margin_right, Length::Auto);
        // Whether a float narrows the band the box ends up in.
        let narrowed = band < content.width - 0.01 || left > 0.01;
        let x = if !narrowed && dy <= 0.001 {
            // No float beside it where it was laid out: where its own layout put it.
            bb.x - content.x
        } else if auto_start && auto_end {
            left + ((band - bb.width) / 2.0).max(0.0)
        } else if auto_start {
            left + (band - bb.width - margin.right.max(0.0)).max(0.0)
        } else if narrowed {
            // Beside a float a start margin may lie over it, never push the box
            // before the band (Chrome 148: margin-left -20 beside a right float
            // sits at 0).
            left.max(margin.left)
        } else {
            // Moved below every float: its own margin, negative too (Chrome: -20).
            margin.left
        };
        let dx = content.x + x - bb.x;
        if dx.abs() > 0.001 || dy > 0.001 {
            crate::flex::translate_subtree(child, dx, dy);
        }
        dy
    }

    /// CSS 2.1 §9.5: a block that establishes a formatting context
    /// (overflow other than visible, flex, grid) must not overlap the
    /// floats beside it; it is laid out in the band they leave free.
    pub(crate) fn narrow_beside_floats(
        child: &LayoutBox,
        floats: &FloatContext,
        cb: &mut Dimensions,
        cursor_y: f32,
    ) {
        if floats.is_empty()
            || !matches!(child.box_type, BoxType::Block)
            || !Self::avoids_floats(child)
        {
            return;
        }
        let width = cb.content.width;
        // A box with `clear` is laid out below the floats it clears
        // (`apply_clearance` moves it after its layout): the band beside
        // it is the one at that level, not at the cursor. Narrowed at the
        // cursor, a `clear: both; display: flex` box after a 180px float
        // sat under it at x 180, 620 wide (Chrome: 0, 800).
        let bottoms = |v: &Vec<FloatExclusion>| v.iter().map(|f| f.rect.bottom()).fold(0.0, f32::max);
        let y = match child.clear {
            Clear::None => cursor_y,
            Clear::Left => cursor_y.max(bottoms(&floats.left_floats)),
            Clear::Right => cursor_y.max(bottoms(&floats.right_floats)),
            _ => cursor_y
                .max(bottoms(&floats.left_floats))
                .max(bottoms(&floats.right_floats)),
        };
        let (left, right) = floats.available_width(y, width);
        if left > 0.0 || right < width {
            // The box's own margins may lie over the floats: only the part of a
            // float that reaches past a margin narrows it (Chrome 148: margin-left
            // 20 beside a 100px float is 100/300, margin-left 150 is 150/250). The
            // containing block is the band widened by the margins the floats cover,
            // so the margins laid out inside it put the border box at
            // `max(band start, margin)`. An auto margin counts as 0 here.
            let margin = |m: &Length| match m {
                Length::Auto => 0.0,
                m => child.length_to_px(m, width),
            };
            let (ml, mr) = (margin(&child.style.margin_left), margin(&child.style.margin_right));
            let start = left.max(ml) - ml;
            let end = right.min(width - mr) + mr;
            cb.content.x += start;
            cb.content.width = (end - start).max(0.0);
        }
    }

    pub(crate) fn layout_block_children(&mut self, definite_height: Option<f32>) {
        self.layout_block_children_inner(definite_height, None);
    }

    /// Layout block children with margin collapse.
    pub(crate) fn layout_block_children_with_collapse_run(
        &mut self,
        margin_context: &mut MarginCollapseContext,
        float_context: &mut FloatContext,
        definite_height: Option<f32>,
        may_remeasure: bool,
    ) {
        self.layout_block_children_inner(
            definite_height,
            Some((margin_context, float_context, may_remeasure)),
        );
    }

    /// Unified block-children layout used by both [`layout_block_children`]
    /// and [`layout_block_children_with_collapse_run`]. When `collapse` is
    /// `Some`, in-flow block children participate in vertical margin collapse.
    fn layout_block_children_inner(
        &mut self,
        definite_height: Option<f32>,
        mut collapse: Option<(&mut MarginCollapseContext, &mut FloatContext, bool)>,
    ) {
        if self.style.display.is_table() {
            return table::layout_table_contents(self);
        }
        let mut cursor_y = 0.0;
        let mut cursor_x = 0.0;
        let mut line_height = 0.0_f32;
        // Extent of the current line BELOW the baseline contributed by boxes
        // whose bottom edge IS their baseline (empty atomic inlines, images):
        // the strut's descent extends the line box under them.
        let mut line_below_baseline = 0.0_f32;
        // Above/below-baseline extents of the current line's baseline-anchored
        // members; the strut floors both when the line closes (line_advance).
        let mut line_extents = (0.0_f32, 0.0_f32);
        let container_width = self.dimensions.content.width;
        let text_align = self.style.text_align;
        // INLINE-MID-LINE: a non-atomic inline starts mid-line and wraps on
        // left-aligned, left-to-right lines with no floats beside them. Centred
        // and right-aligned lines, and lines beside floats, keep moving an
        // inline that does not fit to the next line for now.
        let inline_flows = matches!(text_align, TextAlign::Left)
            && self.style.direction == rustkit_css::Direction::Ltr;
        let strut_descent = self.inline_strut_descent();
        let strut = Self::text_line_box_extents(&self.style);
        // A `<br>` on an otherwise empty line still produces a line box of
        // the container's line-height (CSS 2.1 §9.4.2 / §10.8).
        let empty_line_height = self.get_line_height();
        // white-space: nowrap|pre suppress soft-wrapping of inline-level
        // children — the line box grows past container_width and overflow
        // handles any scroll. Captured before the &mut children borrow.
        let container_allows_wrap = !matches!(
            self.style.white_space,
            rustkit_css::WhiteSpace::Nowrap | rustkit_css::WhiteSpace::Pre
        );
        // css-text-3 §5.1: an author `width: 0` is a RESOLVED used width, so
        // text in it wraps at every opportunity it has (WPT
        // break-boundary-2-chars-001: `a` / `b` / `c` down a zero-wide
        // break-all inline-block). The block path reads a bare 0 as "no
        // resolved width yet" (intrinsic pass); only the container can say
        // which zero this is. Absolute lengths only — a percentage of an
        // unresolved parent also lands on 0 and must keep the guard.
        let container_is_definite_zero = container_width <= 0.0
            && (matches!(self.style.width, Length::Zero)
                || matches!(self.style.width, Length::Px(px) if px <= 0.0));

        // Track lines for text-align adjustment after layout: (start_index, end_index, line_width)
        let mut lines: Vec<(usize, usize, f32, (f32, f32))> = Vec::new();
        let mut line_start_index: Option<usize> = None;
        let mut line_width = 0.0_f32;
        // IFC Slice B2: phase-5 mid-line splits whose CLOSED lines (line 0
        // + middles) need alignment after the loop: (line_start, text_index).
        let mut split_records: Vec<(usize, usize)> = Vec::new();
        // The edge of the text last placed on the open line, for the
        // cross-node seam kern (`seam_kern`).
        let mut seam: Option<SeamEdge> = None;
        // Floats placed among these children, in content-box coordinates
        // (x from 0 at the content edge, y relative to the content top).
        // A block that shares its parent's formatting context starts with
        // that context's floats (CSS 2.1 §9.5; see `context_floats`).
        let shares_context = self.context_floats.is_some();
        let mut floats = self
            .context_floats
            .take()
            .map(|f| f.translated(-self.dimensions.content.x, -self.dimensions.content.y))
            .unwrap_or_default();
        let mut last_float_top = 0.0_f32;
        // In-flow block children that do not establish a formatting context
        // share this one: they get its floats and hand theirs back. The
        // children of a flex, grid or multi-column container do not.
        let hands_floats_down = !(self.style.display.is_flex() || self.style.display.is_grid())
            && multicol::column_geometry(&self.style, container_width).is_none();
        // Content a left float placed mid-line pushed right: (start, end, dx).
        let mut line_shifts: Vec<(usize, usize, f32)> = Vec::new();
        // Abspos boxes that were inline-level, placed on a line: (index, the
        // width of that line's band beside the floats). `text-align` moves
        // them with their line (CH2.B25b).
        let mut inline_oof: Vec<(usize, f32)> = Vec::new();
        // The first of them placed while no line was open: the next line
        // that opens starts at it, so it is aligned with that line.
        let mut pending_oof: Option<usize> = None;

        // `cb.content.height = cursor_y` below is the STATIC POSITION trick
        // (calculate_block_position stacks a box at cb.y + cb.height), not
        // the containing block's height — so `bottom: 0` / `inset: 0` on an
        // abspos child resolves against "content laid out so far". A
        // `::after { inset: 0 }` cover on a `height: 100px` div holding two
        // 27px lines came out 54px tall (WPT overflow-wrap-anywhere-001).
        // Once this box is final, reanchor_absolute_children re-resolves the
        // child against the real padding box (CSS 2.1 §10.1).

        // PRE-WRAP-NEWLINE-AT-INLINE-END: the inline before this child ended with a preserved
        // newline, so this child starts the next line box (`inline_ends_with_preserved_newline`).
        let mut break_after_inline = false;
        for (i, child) in self.children.iter_mut().enumerate() {
            if std::mem::take(&mut break_after_inline) {
                seam = None;
                if let Some(start) = line_start_index {
                    lines.push((
                        start,
                        i,
                        line_width,
                        floats.line_band(cursor_y, empty_line_height, container_width),
                    ));
                }
                cursor_y += if cursor_x > 0.0 || line_height > 0.0 {
                    line_advance(line_height, line_below_baseline, line_extents, strut)
                } else {
                    empty_line_height
                };
                cursor_x = 0.0;
                line_height = 0.0;
                line_below_baseline = 0.0;
                line_extents = (0.0, 0.0);
                line_start_index = None;
                line_width = 0.0;
                pending_oof = None;
            }
            break_after_inline = Self::inline_ends_with_preserved_newline(child);
            // Skip absolutely/fixed positioned children for flow layout.
            // The stand-in's height is the flow cursor (static position);
            // `bottom`/`inset` are re-resolved against the real padding box
            // by reanchor_absolute_children once this box is final.
            if child.position == Position::Absolute || child.position == Position::Fixed {
                // Out-of-flow boxes do not participate in margin collapsing
                // (CSS 2.1 §8.3.1). The static position is past the pending
                // sibling margin, materialized here; the box's own top margin
                // goes on top of it rather than collapsing with it (Chromium:
                // `<p>` then `margin-top:50px` abspos sits 16 + 50 below the
                // text, WPT clip-path-rectangle-ref; CH2.B24). A replaced box
                // never reads a margin context, so it needs the cursor to
                // carry the margin as well. The live context stays intact for
                // the next in-flow sibling (an abspos box between two blocks
                // must not swallow the margin between them).
                //
                // An abspos box is blockified, and a block-level box closes
                // the open line: its static position is below that line box,
                // not at its top (Chromium 148: after a 20px inline-block
                // with `margin-bottom:15px`, 39 below the container top, not
                // 0; CH2.B25). An open line has already taken the pending
                // margin, so at most one of the two terms is non-zero.
                //
                // An abspos box that was inline-level before it was
                // blockified keeps the place it would have had on the line:
                // the line's top, after what the line holds so far (Chromium
                // 148: `ab<span style=position:absolute>` at x 19, y 0, not
                // below the line), past the floats that narrow the line. The
                // line's `text-align` moves it with the line (CH2.B25b).
                let mut cb = self.dimensions.clone();
                cb.content.height = cursor_y
                    + collapse
                        .as_ref()
                        .map_or(0.0, |(margin_ctx, _, _)| margin_ctx.resolve());
                if child.style.abspos_was_inline_level {
                    let (line_left, band_width) =
                        floats.line_band(cursor_y, empty_line_height, container_width);
                    cb.content.x += line_left + cursor_x;
                    inline_oof.push((i, band_width));
                    if line_start_index.is_none() && pending_oof.is_none() {
                        pending_oof = Some(i);
                    }
                } else {
                    cb.content.height += open_line_advance(
                        cursor_x,
                        line_height,
                        line_below_baseline,
                        line_extents,
                        strut,
                    );
                }
                // This box is the child's containing block and knows its own
                // height: hand the child its real padding box, so it lays its
                // children out once, at the height its re-anchor will keep.
                if child.position == Position::Absolute && self.position != Position::Static {
                    if let Some(h) = definite_height {
                        let pb = self.dimensions.padding_box();
                        child.abspos_cb_hint = Some(Rect::new(
                            pb.x,
                            pb.y,
                            pb.width,
                            h + self.dimensions.padding.top + self.dimensions.padding.bottom,
                        ));
                    }
                }
                if let Some((_, float_context, _)) = collapse.as_mut() {
                    let mut oof_margin_context = MarginCollapseContext::new();
                    child.layout_with_collapse_in(&cb, &mut oof_margin_context, float_context, None);
                } else {
                    child.layout_with_definite_height(&cb, cb.content.height);
                }
                // A box that is not a block never takes the hint (#1043 R1
                // LOW): it must not outlive this layout.
                child.abspos_cb_hint = None;
                continue;
            }

            // CSS 2.1 §9.5.1: a float leaves the flow. Its top is the
            // current line's top (never above an earlier float); it goes
            // as far left/right as the floats already placed allow, moving
            // down until it fits. The flow cursor does not advance. Before
            // this, a float laid out at x=0 like a block (left and right
            // floats alike), so a row of `float:left` items stacked on top
            // of each other. In the collapse path it is laid out against
            // throwaway contexts: floats take no part in margin collapsing,
            // and `layout_float`'s own placement (absolute exclusion rects
            // measured against a relative width) is replaced by place_float's.
            if child.float != Float::None {
                let mut cb = self.dimensions.clone();
                cb.content.height = cursor_y;
                if collapse.is_some() {
                    child.layout_with_collapse_in(
                        &cb,
                        &mut MarginCollapseContext::new(),
                        &mut FloatContext::new(),
                        definite_height,
                    );
                } else {
                    child.layout_with_percent_base(
                        &cb,
                        definite_height.or((cb.content.height > 0.0).then_some(cb.content.height)),
                    );
                }
                // A float that does not fit beside the content already on
                // the line goes below that line (CSS 2.1 §9.5.1 rules 6
                // and 8: it may not overlap the line's content).
                let (old_left, old_width) =
                    floats.line_band(cursor_y, empty_line_height, container_width);
                // The block before it keeps its margin: the float starts past
                // the pending margin, and its own does not collapse with it
                // (CSS 2.1 §8.3.1). The context stays for the next block.
                let pending_margin = collapse
                    .as_ref()
                    .map_or(0.0, |(margin_ctx, _, _)| margin_ctx.resolve());
                let mut start_y = (cursor_y + pending_margin).max(last_float_top);
                if cursor_x > 0.0
                    && cursor_x + child.dimensions.margin_box().width > old_width + 0.01
                {
                    start_y = start_y.max(
                        cursor_y
                            + line_advance(line_height, line_below_baseline, line_extents, strut),
                    );
                }
                last_float_top = Self::place_float(child, &mut floats, &self.dimensions, start_y);
                // A left float placed on the current line pushes the content
                // already on it right: the line box now starts after it.
                if cursor_x > 0.0 && child.float == Float::Left {
                    let new_left = floats
                        .line_band(cursor_y, empty_line_height, container_width)
                        .0;
                    if let Some(start) = line_start_index.filter(|_| new_left > old_left) {
                        line_shifts.push((start, i, new_left - old_left));
                    }
                }
                continue;
            }

            // Check if child is an atomic inline (inline-block/-flex/-grid)
            let is_inline_block = child.style.display.is_atomic_inline();

            // Line boxes interrupt margin adjacency (CSS 2.1 §8.3.1): any
            // inline-level child (inline-block, inline, text, replaced) must
            // first materialize the pending block margin into the cursor —
            // otherwise the preceding block's bottom margin is silently
            // dropped — and must not collapse margins across the line box.
            // A replaced element (`BoxType::Image`) is inline-level only when it is
            // displayed inline: a block-level one (`<video style="display:block">`) is
            // a block box whose margins adjoin its siblings' (Chromium 148; a replaced
            // box is never empty, so they never collapse through it).
            // A form control likewise (row FORM-CONTROL-FLOAT-AVOID: Chrome 148
            // collapses a `display: block` input's top margin with the one before it).
            if let Some((margin_context, _, _)) = collapse.as_mut() {
                let is_inline_level = is_inline_block
                    || matches!(
                        child.box_type,
                        BoxType::Inline | BoxType::Text(_) | BoxType::LineBreak
                    )
                    || (matches!(child.box_type, BoxType::Image { .. } | BoxType::FormControl(_))
                        && matches!(child.style.display, rustkit_css::Display::Inline));
                if is_inline_level {
                    cursor_y += margin_context.resolve();
                    margin_context.reset();
                    // A line box ends a chain an empty first child had carried on.
                    margin_context.first_child_top_adjoined = false;
                }
            }

            // `<br>`: forced line break — close the current line box. With
            // nothing on the line yet, the break still advances by one
            // empty line box.
            if matches!(child.box_type, BoxType::LineBreak) {
                seam = None;
                if let Some(start) = line_start_index {
                    lines.push((
                        start,
                        i,
                        line_width,
                        floats.line_band(cursor_y, empty_line_height, container_width),
                    ));
                }
                let advance = if cursor_x > 0.0 || line_height > 0.0 {
                    line_advance(line_height, line_below_baseline, line_extents, strut)
                } else {
                    empty_line_height
                };
                child.dimensions.content = Rect::new(
                    self.dimensions.content.x
                        + floats
                            .line_band(cursor_y, empty_line_height, container_width)
                            .0
                        + cursor_x,
                    self.dimensions.content.y + cursor_y,
                    0.0,
                    0.0,
                );
                cursor_y += advance;
                cursor_x = 0.0;
                line_height = 0.0;
                line_below_baseline = 0.0;
                line_extents = (0.0, 0.0);
                line_start_index = None;
                line_width = 0.0;
                pending_oof = None;
                continue;
            }

            // CSS2 §9.4.2: ALL inline-level boxes share line boxes, not just
            // atomic inlines — non-atomic inline boxes (spans/links), inline
            // form controls and inline images flow on the same line. A text
            // run joins the current line only when it fits the remaining
            // space as a single line; longer text keeps the block path and
            // wraps there (full IFC text splitting is a later phase).
            // CSS 2.1 §9.5: the band this line box has beside the floats
            // (the whole content width when there are none).
            let (mut line_left, mut line_avail) =
                floats.line_band(cursor_y, empty_line_height, container_width);
            let flows_inline = is_inline_block
                || (child.style.display == rustkit_css::Display::Inline
                    && matches!(
                        child.box_type,
                        BoxType::Inline | BoxType::FormControl(_) | BoxType::Image { .. }
                    ))
                // IFC Slice B (symmetric join): a fitting text run joins the
                // line from ANY cursor position, including 0. The old
                // cursor_x > 0 gate sent the FIRST text sibling down the
                // block path, so `Some <b>bold</b> text` stacked as
                // "Some" / "bold text" — half line-model, half leaf-model
                // (session-3 falsification). Non-fitting text keeps the
                // block path (wrap or phase-5 split as before).
                // Under nowrap/pre, text never soft-wraps, so it joins the
                // line from any cursor position — even past container_width
                // (e.g. whitespace between inline-blocks in an overflow-x
                // scroller). Otherwise it flows inline only when it fits.
                || (matches!(child.box_type, BoxType::Text(_))
                    && (!container_allows_wrap
                        || child.text_single_line_width() <= line_avail - cursor_x));

            if flows_inline {
                // Cross-node shaping: kern the seam pair with the text
                // before this child, as one shaped run would.
                let kern = Self::seam_kern(seam.as_ref(), Self::seam_edge(child, false).as_ref());
                cursor_x += kern;
                line_width += kern;
                // Inline-level content never collapses margins with siblings
                // (and an inline-block establishes its own BFC), so lay it
                // out against a throwaway context instead of leaking margins
                // into the parent's.
                let mut ib_margin_context = MarginCollapseContext::new();
                // Layout inline-level child to get its dimensions first
                let mut cb = self.dimensions.clone();
                cb.content.x = self.dimensions.content.x + line_left + cursor_x;
                cb.content.y = self.dimensions.content.y + cursor_y;
                // Children self-position at cb.y + cb.height; the cursor is
                // already baked into cb.y, so the height term must be zero.
                cb.content.height = 0.0;
                if inline_flows
                    && container_allows_wrap
                    && floats.is_empty()
                    && matches!(child.box_type, BoxType::Inline)
                    && child.style.display == rustkit_css::Display::Inline
                {
                    child.inline_flow = Some(InlineFlow {
                        left: self.dimensions.content.x + line_left,
                        width: line_avail,
                        line_top: self.dimensions.content.y + cursor_y,
                        pen: cursor_x,
                    });
                }
                if let Some((_, float_context, _)) = collapse.as_mut() {
                    child.layout_with_collapse_in(
                        &cb,
                        &mut ib_margin_context,
                        float_context,
                        definite_height,
                    );
                } else {
                    child.layout_with_percent_base(
                        &cb,
                        definite_height.or((cb.content.height > 0.0).then_some(cb.content.height)),
                    );
                }

                let child_width = child.dimensions.margin_box().width;
                let child_height = child.dimensions.margin_box().height;
                let splits_across_lines = matches!(child.box_type, BoxType::Inline);
                // The width that must fit beside the floats before the box
                // may sit on a line (none for an inline, which splits).
                let fit_width = if splits_across_lines {
                    0.0
                } else {
                    child_width
                };

                // Check if child fits on current line (nowrap/pre never soft-wrap)
                // An inline that started here and wrapped in flow is already
                // split across the lines (INLINE-MID-LINE).
                if container_allows_wrap
                    && cursor_x > 0.0
                    && cursor_x + child_width > line_avail
                    && child.inline_flow_end.is_none()
                {
                    // Record completed line for text-align
                    if let Some(start) = line_start_index {
                        lines.push((
                            start,
                            i,
                            line_width,
                            floats.line_band(cursor_y, empty_line_height, container_width),
                        ));
                    }

                    // Wrap to next line
                    cursor_y += line_advance(line_height, line_below_baseline, line_extents, strut);
                    cursor_x = 0.0;
                    line_height = 0.0;
                    line_below_baseline = 0.0;
                    line_extents = (0.0, 0.0);
                    line_start_index = Some(i);
                    line_width = 0.0;

                    // Re-layout at new position
                    // The next line may be narrowed by floats too: move down
                    // until the box fits beside them or none remain. A
                    // non-atomic inline splits instead (it keeps the band).
                    (line_left, line_avail) = Self::fitting_band(
                        &floats,
                        &mut cursor_y,
                        fit_width,
                        empty_line_height,
                        container_width,
                    );
                    cb.content.x = self.dimensions.content.x + line_left;
                    cb.content.y = self.dimensions.content.y + cursor_y;
                    if let Some((_, float_context, _)) = collapse.as_mut() {
                        child.layout_with_collapse_in(
                            &cb,
                            &mut ib_margin_context,
                            float_context,
                            definite_height,
                        );
                    } else {
                        child.layout_with_percent_base(
                            &cb,
                            definite_height
                                .or((cb.content.height > 0.0).then_some(cb.content.height)),
                        );
                    }
                }

                // At the start of a line beside floats, a box too wide for
                // the band moves down until it fits (CSS 2.1 §9.5).
                if container_allows_wrap
                    && !splits_across_lines
                    && cursor_x == 0.0
                    && child_width > line_avail + 0.01
                    && line_avail < container_width
                {
                    let y0 = cursor_y;
                    (line_left, _) = Self::fitting_band(
                        &floats,
                        &mut cursor_y,
                        child_width,
                        empty_line_height,
                        container_width,
                    );
                    if cursor_y != y0 {
                        cb.content.x = self.dimensions.content.x + line_left;
                        cb.content.y = self.dimensions.content.y + cursor_y;
                        if let Some((_, float_context, _)) = collapse.as_mut() {
                            child.layout_with_collapse_in(
                                &cb,
                                &mut ib_margin_context,
                                float_context,
                                definite_height,
                            );
                        } else {
                            child.layout_with_percent_base(
                                &cb,
                                definite_height
                                    .or((cb.content.height > 0.0).then_some(cb.content.height)),
                            );
                        }
                    }
                }

                // Track line start
                if line_start_index.is_none() {
                    line_start_index = Some(pending_oof.take().unwrap_or(i));
                }

                // Position the child. The cursor addresses the MARGIN box;
                // the content rect sits margin+border+padding inside it
                // (dropping border/padding here shifted every decorated
                // inline-block up-left by border+padding).
                child.dimensions.content.x = self.dimensions.content.x
                    + line_left
                    + cursor_x
                    + child.dimensions.margin.left
                    + child.dimensions.border.left
                    + child.dimensions.padding.left;
                child.dimensions.content.y = self.dimensions.content.y
                    + cursor_y
                    + child.dimensions.margin.top
                    + child.dimensions.border.top
                    + child.dimensions.padding.top;

                // NON-REPLACED inline (§10.6.1/§10.8.1): the rect is the
                // content area, but the LINE still advances by the child's
                // line-height, and the content box sits a half-leading below
                // the line top. Replaced/atomic inlines keep border-box line
                // sizing. Without the decoupling, shrinking the rect would
                // collapse every line to font height — the advance and the
                // report are different quantities.
                if matches!(child.box_type, BoxType::Inline) {
                    let (_, half_leading) = child.inline_content_area();
                    // Negative too: the rect sits above its slot when the
                    // line-height is smaller than the content area.
                    if half_leading != 0.0 {
                        child.shift_inline_content_area(half_leading);
                    }
                    line_height = line_height.max(child.get_line_height());
                    // The inline's text wrapped onto several line boxes: the
                    // flow must advance past ALL of them, exactly as the
                    // phase-5 split below does for a bare text run. Before
                    // n50 the line advanced by ONE line-height and the next
                    // block sibling was laid over lines 2..n (`<p><span>long
                    // text</span></p>` was one line tall; `<pre><code>` six
                    // lines painted over the following paragraph).
                    let wrapped_pitch = Self::set_wrapped_pitch(child, strut);
                    if let Some((n_lines, last_end, _)) =
                        Self::inline_wrapped_tail(child, self.dimensions.content.x)
                    {
                        // SET2 (see the split run): the strut union per line.
                        let (own, lh, pitch) =
                            wrapped_pitch.unwrap_or(((0.0, 0.0), line_height, line_height));
                        // WRAPPED-SPAN-STRUT: SET2 steps the lines by the strut union, but each
                        // line's baseline is also the LARGER ascent below its top, and the span
                        // was left at its own half-leading. When the strut reaches higher above
                        // the baseline than the run's box, the run sits that much lower on every
                        // line (Chrome for Testing 148: a 12.8px span with line-height 1.5 in a
                        // 16px Segoe UI block sits 17 - 15 = 2 lower; under Arial the two are
                        // equal). Only an inline that starts its line: one after other content
                        // shares a baseline the recorded-lines pass seats.
                        let seat = (strut.0 - own.0).max(0.0);
                        if wrapped_pitch.is_some() && cursor_x == 0.0 && seat > 0.0 {
                            crate::flex::translate_subtree(child, 0.0, seat);
                        }
                        if let Some(start) = line_start_index {
                            lines.push((
                                start,
                                i + 1,
                                line_width + child_width,
                                floats.line_band(cursor_y, empty_line_height, container_width),
                            ));
                        }
                        let first = (line_extents.0.max(own.0), line_extents.1.max(own.1));
                        cursor_y += line_advance(line_height, line_below_baseline, first, strut)
                            .max(lh)
                            + (n_lines as f32 - 2.0).max(0.0) * pitch;
                        cursor_x = (last_end
                            - floats
                                .line_band(cursor_y, empty_line_height, container_width)
                                .0)
                            .max(0.0);
                        line_width = cursor_x;
                        line_height = lh;
                        line_below_baseline = 0.0;
                        line_extents = own;
                        line_start_index = Some(i);
                        seam = Self::seam_edge(child, true);
                        continue;
                    }
                    // The atomic inlines inside it are on this line too.
                    // Not above: wrapped text inside one of them is counted
                    // there as the inline's own lines, and both together
                    // made a two-line `inline-block` heading in a link 130
                    // tall for its 76.
                    line_height = line_height.max(child.tallest_atomic_in_inline());
                } else {
                    line_height = line_height.max(child_height);
                }
                // Advance cursor
                cursor_x += child_width;
                line_width += child_width;
                seam = Self::seam_edge(child, true);
                // vertical-align: top|bottom boxes do not anchor to the
                // baseline at all (CSS2 §10.8): a top-aligned box hangs from
                // the line-box top, so a tall one SWALLOWS the strut instead
                // of stacking above its descent. Extending the strut under
                // them made every nowrap card row strut_descent too tall —
                // sticky-scroll's .horizontal-scroll read 156.8 where Chrome
                // reads 150 (+6.8 = descent + half-leading at line-height
                // 1.6), and the error cascaded into every later sibling's y.
                // Every baseline-anchored member raises the line's ascent or
                // deepens its descent; the line box is their sum, not the
                // tallest member (n54: `<label>Text:</label><input>` with no
                // whitespace between built a 19px line for Chrome's 24).
                let member_extents = match child.float {
                    Float::None => child.line_member_baseline_extents(&self.style),
                    _ => None,
                };
                if let Some((above, below)) = member_extents {
                    line_extents = (line_extents.0.max(above), line_extents.1.max(below));
                }
                if child.aligns_own_baseline() && child.baseline_is_bottom_edge() {
                    // Box bottom sits ON the baseline; the strut extends the
                    // line box below it (CSS2 §10.8.1).
                    line_below_baseline = line_below_baseline.max(child_height + strut_descent);
                }

                if child.float != Float::None {
                    // Floated elements don't affect cursor
                    cursor_x -= child_width;
                    line_width -= child_width;
                }
            } else if Self::text_splits_inline(child, cursor_x) {
                // Phase 5 (IFC text splitting): a text run that does NOT fit
                // the remaining space fills it and wraps onward at full
                // width instead of dropping to its own block row.
                let cb = self.dimensions.clone();
                let line_top = self.dimensions.content.y + cursor_y;
                let kern = Self::seam_kern(seam.as_ref(), Self::seam_edge(child, false).as_ref());
                cursor_x += kern;
                line_width += kern;
                let (n_lines, last_w) = child.layout_text_in_flow(
                    &cb,
                    line_top,
                    cursor_x,
                    &floats,
                    (line_left, line_avail),
                );
                seam = Self::seam_edge(child, true);
                let lh = child.get_line_height();
                if n_lines <= 1 {
                    // Degenerate (shaping fallback): continue the line.
                    cursor_x += last_w;
                    line_width += last_w;
                    line_height = line_height.max(lh);
                } else {
                    // Line 0 closes the current line box; middle lines are
                    // full; the LAST line stays open for following content.
                    // B2: the closed lines are aligned by align_split_close
                    // after the loop (the open last line is aligned by the
                    // recorded-lines pass when it eventually closes).
                    split_records.push((line_start_index.unwrap_or(i), i));
                    // SET2: every line is the union of the strut and the
                    // run's box, so the middle lines step by that pitch and
                    // the open last line carries the run's extents.
                    let (own, _, pitch) =
                        Self::set_wrapped_pitch(child, strut).unwrap_or(((0.0, 0.0), lh, lh));
                    let first = (line_extents.0.max(own.0), line_extents.1.max(own.1));
                    cursor_y += line_advance(line_height, line_below_baseline, first, strut).max(lh)
                        + (n_lines as f32 - 2.0).max(0.0) * pitch;
                    cursor_x = last_w;
                    line_width = last_w;
                    line_height = lh;
                    line_below_baseline = 0.0;
                    line_extents = own;
                    line_start_index = Some(i);
                }
            } else {
                seam = None;
                // Regular block layout
                pending_oof = None;
                // First, finish any inline-block line
                if cursor_x > 0.0 {
                    if let Some(start) = line_start_index {
                        lines.push((
                            start,
                            i,
                            line_width,
                            floats.line_band(cursor_y, empty_line_height, container_width),
                        ));
                    }
                    cursor_y += line_advance(line_height, line_below_baseline, line_extents, strut);
                    cursor_x = 0.0;
                    line_height = 0.0;
                    line_below_baseline = 0.0;
                    line_extents = (0.0, 0.0);
                    line_start_index = None;
                    line_width = 0.0;
                }

                let mut cb = self.dimensions.clone();
                cb.content.height = cursor_y;
                Self::narrow_beside_floats(child, &floats, &mut cb, cursor_y);
                let shared =
                    Self::shared_floats(child, hands_floats_down, &floats, &self.dimensions);
                child.context_floats = shared.clone();

                let shift = if let Some((margin_context, float_context, may_remeasure)) =
                    collapse.as_mut()
                {
                    let margins_before = shared.as_ref().map(|_| margin_context.clone());
                    match (container_is_definite_zero, &child.box_type) {
                        // Author `width: 0`: block-path text wraps against it
                        // (see layout_text_with_zero_wrap). Text has no margins
                        // to collapse, so bypassing the collapse entry is exact.
                        (true, BoxType::Text(t)) => {
                            let t = t.clone();
                            child.layout_text_with_zero_wrap(t, &cb, true);
                        }
                        _ => child.layout_flow_box(
                            &cb,
                            margin_context,
                            float_context,
                            definite_height,
                            *may_remeasure
                                || (shared.is_some()
                                    && child.clear != Clear::None
                                    && !floats.is_empty()),
                        ),
                    }
                    // A cleared block that shares the floats is laid out again
                    // where its clearance puts it (same pending margins), so its
                    // lines are broken beside the floats it actually sits next to.
                    let shift = Self::clearance_shift(child, &floats, self.dimensions.content.y);
                    if let (true, Some(before)) = (shift > 0.0, margins_before) {
                        **margin_context = before;
                        cb.content.height += shift;
                        child.context_floats = shared;
                        child.layout_with_collapse_in(
                            &cb,
                            margin_context,
                            float_context,
                            definite_height,
                        );
                    }
                    // cursor_y below is read from the child's border box, so the
                    // clearance shift carries into the flow; so does the move down
                    // that keeps a float-avoiding box off the floats (§9.5).
                    Self::apply_clearance(child, &mut floats, self.dimensions.content.y);
                    Self::place_beside_floats(child, &floats, &self.dimensions);
                    shift
                } else {
                    match (container_is_definite_zero, &child.box_type) {
                        // Author `width: 0`: block-path text wraps against it
                        // (see layout_text_with_zero_wrap).
                        (true, BoxType::Text(t)) => {
                            let t = t.clone();
                            child.layout_text_with_zero_wrap(t, &cb, true);
                        }
                        _ => child.layout_with_percent_base(
                            &cb,
                            definite_height
                                .or((cb.content.height > 0.0).then_some(cb.content.height)),
                        ),
                    }
                    let shift = Self::clearance_shift(child, &floats, self.dimensions.content.y);
                    if shift > 0.0 && shared.is_some() {
                        cb.content.height += shift;
                        cursor_y += shift;
                        child.context_floats = shared;
                        child.layout_with_percent_base(
                            &cb,
                            definite_height
                                .or((cb.content.height > 0.0).then_some(cb.content.height)),
                        );
                    }
                    cursor_y +=
                        Self::apply_clearance(child, &mut floats, self.dimensions.content.y);
                    cursor_y += Self::place_beside_floats(child, &floats, &self.dimensions);
                    shift
                };
                if let Some(f) = child.context_floats.take() {
                    floats = f.translated(-self.dimensions.content.x, -self.dimensions.content.y);
                }

                // An inline-level box (e.g. a styled <span>/<a>) laid out on
                // its own is centered/right-aligned as a single-item line so
                // its box decoration follows text-align.
                if matches!(child.box_type, BoxType::Inline) {
                    lines.push((
                        i,
                        i + 1,
                        child.dimensions.margin_box().width,
                        (0.0, container_width),
                    ));
                }
                // IFC Slice A: a text run laid on the block path (a lone or
                // first text child — the inline gate requires cursor_x > 0)
                // is a single-item line. Leaves no longer self-align, so
                // without this record centered headings would go left.
                if matches!(child.box_type, BoxType::Text(_)) {
                    lines.push((
                        i,
                        i + 1,
                        child.dimensions.content.width,
                        (0.0, container_width),
                    ));
                }

                if let Some((margin_context, _, _)) = collapse.as_mut() {
                    // An empty block leaves the flow where it was, its margins all
                    // pending. If clearance moved it, the flow resumes one TOP
                    // margin above its border edge, with its own two margins
                    // pending, so the next box sits at
                    // `y - top + collapse(top, bottom, next top)` (Chromium 143,
                    // top and bottom margins set apart, negative ones too).
                    let through = std::mem::take(&mut margin_context.child_collapsed_through);
                    if through && shift > 0.0 {
                        let (top, bottom) =
                            (child.dimensions.margin.top, child.dimensions.margin.bottom);
                        margin_context.reset();
                        margin_context.add_margin(top);
                        margin_context.add_margin(bottom);
                        cursor_y =
                            child.dimensions.border_box().y - self.dimensions.content.y - top;
                    }
                    if child.float == Float::None && !through {
                        cursor_y =
                            child.dimensions.border_box().bottom() - self.dimensions.content.y;
                        if matches!(child.box_type, BoxType::Image { .. })
                            && child.style.display == rustkit_css::Display::Inline
                        {
                            cursor_y += strut_descent;
                        }
                    }
                } else if child.float == Float::None {
                    cursor_y += child.dimensions.margin_box().height;
                    // An inline image on the baseline leaves the strut's
                    // descent + half-leading below it (see inline_strut_descent).
                    if matches!(child.box_type, BoxType::Image { .. })
                        && child.style.display == rustkit_css::Display::Inline
                    {
                        cursor_y += strut_descent;
                    }
                }
            }
        }

        // Record any remaining inline-block line
        if cursor_x > 0.0 {
            if let Some(start) = line_start_index {
                lines.push((
                    start,
                    self.children.len(),
                    line_width,
                    floats.line_band(cursor_y, empty_line_height, container_width),
                ));
            }
            cursor_y += line_advance(line_height, line_below_baseline, line_extents, strut);
        }

        // IFC Slice B2: align the CLOSED lines of each mid-line split
        // (line 0 = prior siblings + first fragment as one unit; middles
        // per-line) before the recorded-lines pass touches last fragments.
        for (start, end, dx) in line_shifts {
            Self::shift_line_content(&mut self.children[start..end], dx);
        }

        for (start, ti) in split_records {
            Self::align_split_close(
                &mut self.children,
                start,
                ti,
                container_width,
                text_align,
                &floats,
                self.dimensions.content.y,
                empty_line_height,
            );
        }

        // Apply text-align to all recorded lines
        let line_ranges: Vec<(usize, usize)> = lines.iter().map(|l| (l.0, l.1)).collect();
        let valign_font = self.style.clone();
        // YT-CARD-SUBTITLE: wrapped inlines align line by line over all their
        // records at once; the records they took are not aligned again.
        let records: Vec<(usize, usize, f32)> = lines.iter().map(|l| (l.0, l.1, (l.3).1)).collect();
        let aligned = Self::align_wrapped_inline_records(&mut self.children, &records, text_align);
        for (r, (start, end, width, (_, band_width))) in lines.into_iter().enumerate() {
            if !aligned[r] {
                Self::apply_text_align_offset(
                    &mut self.children[start..end],
                    width,
                    band_width,
                    text_align,
                );
            }
            // Slice C: vertical alignment about the line baseline.
            Self::apply_vertical_align(&mut self.children[start..end], &valign_font);
        }
        // An inline-level abspos box on no recorded line (alone, or before a
        // block or a break) sits on an empty line and is aligned as one
        // (Chromium 148: alone in a 400px `text-align:center` block, x 200).
        Self::align_lone_inline_oof(&mut self.children, &inline_oof, &line_ranges, text_align);

        // CSS 2.1 §8.3.1: the last in-flow block child's bottom margin is
        // still pending in the context. When this box's own padding-bottom /
        // border-bottom / definite height blocks parent-child collapse, that
        // margin belongs INSIDE this box — materialize it into the content
        // height. (Every padded container was measuring 10px short: the
        // pending margin was silently dropped on return, and the form-control
        // bare-height blobs had calibrated themselves against the deficit.)
        // When collapse-through is allowed (the owner set the flag), the
        // margin stays pending: layout_block_with_collapse adjoins it to the
        // owner's own bottom margin. (It used to be silently dropped here —
        // `ul > li:last-child{margin-bottom:2px}` lost its 2px, and a plain
        // wrapper's last child lost its 4px on css-selectors.) Contexts
        // without the flag — flex/grid item re-layouts, closed bottom edges —
        // keep the margin inside the box, as a formatting root must.
        if let Some((margin_context, _, _)) = collapse {
            if !margin_context.last_child_collapses_through {
                cursor_y += margin_context.resolve();
                margin_context.reset();
            }
        }

        // CSS 2.1 §10.6.7: a box that establishes a formatting context
        // grows to contain its floats (the auto height of a floated card
        // or an `overflow:hidden` row of floated items). Other boxes let
        // them overflow; a clearfix clears them above.
        if !floats.is_empty()
            && (self.formatting_root || crate::margin_collapse::establishes_bfc(&self.style, self.float))
        {
            cursor_y = cursor_y.max(floats.clear_all());
        }

        self.dimensions.content.height = cursor_y;
        if shares_context {
            self.context_floats =
                Some(floats.translated(self.dimensions.content.x, self.dimensions.content.y));
        }
    }
}
