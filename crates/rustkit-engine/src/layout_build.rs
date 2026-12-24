use super::*;

impl Engine {
    /// Check if a style has visible styling (dimensions, background, borders, etc.)
    pub(crate) fn has_visible_styling(style: &ComputedStyle) -> bool {
        // Check for explicit dimensions
        if !matches!(style.width, rustkit_css::Length::Auto)
            || !matches!(style.height, rustkit_css::Length::Auto)
        {
            return true;
        }

        // Check for visible background
        if style.background_color.a > 0.0 && style.background_color != rustkit_css::Color::WHITE {
            return true;
        }

        // Check for background gradient
        if style.background_gradient.is_some() {
            return true;
        }

        // Check for borders (need to check both Px(0.0) and Zero)
        let has_border = |len: &rustkit_css::Length| -> bool {
            !matches!(
                len,
                rustkit_css::Length::Px(0.0) | rustkit_css::Length::Zero
            )
        };
        if has_border(&style.border_top_width)
            || has_border(&style.border_right_width)
            || has_border(&style.border_bottom_width)
            || has_border(&style.border_left_width)
        {
            return true;
        }

        // Check for padding (creates visual space)
        let has_padding = |len: &rustkit_css::Length| -> bool {
            !matches!(
                len,
                rustkit_css::Length::Px(0.0) | rustkit_css::Length::Zero
            )
        };
        if has_padding(&style.padding_top)
            || has_padding(&style.padding_right)
            || has_padding(&style.padding_bottom)
            || has_padding(&style.padding_left)
        {
            return true;
        }

        false
    }

    /// An empty, unstyled block still changes layout when it is dropped:
    /// - its vertical margins collapse THROUGH it into its siblings' (CSS 2.1
    ///   §8.3.1), so `<div style="margin-top:30px"></div>` moves what follows;
    /// - a formatting root (flex, grid, overflow, ...) never collapses through,
    ///   so it keeps the margins on either side apart (body's 8px and an
    ///   `<hr>`'s 8px stack to 16 around an empty flex container);
    /// - `min-height` and `clear` give it extent or clearance;
    /// - a flex or grid item takes a track slot, a gap and free space (an
    ///   empty `flex:1` spacer);
    /// - `aspect-ratio` gives it a height from its width (css-sizing-4 §5).
    pub(crate) fn empty_block_affects_layout(child: &LayoutBox, parent: &ComputedStyle) -> bool {
        use rustkit_css::Length;
        let nonzero = |len: &Length| !matches!(len, Length::Zero | Length::Auto | Length::Px(0.0));
        // Elements only: an anonymous block around collapsed white space is
        // no box at all (and no flex item) in Chrome.
        if !matches!(child.box_type, BoxType::Block) || child.style.display == rustkit_css::Display::None {
            return false;
        }
        let s = &child.style;
        parent.display.is_flex()
            || parent.display.is_grid()
            // An empty row, cell or column still takes its place in the
            // table grid (a `<col width>` has no content at all).
            || s.display.is_table()
            || s.display.is_table_internal()
            || nonzero(&s.margin_top)
            || nonzero(&s.margin_bottom)
            || nonzero(&s.min_height)
            || s.clear != rustkit_css::Clear::None
            || s.aspect_ratio.is_some_and(|r| r.is_finite() && r > 0.0)
            || rustkit_layout::establishes_bfc(s, child.float)
    }

    /// Whether a box participates in inline flow (shares line boxes with
    /// adjacent inline-level siblings). Mirrors the layout-side flows_inline
    /// gate in rustkit-layout's block child loop.
    pub(crate) fn is_inline_level_box(b: &LayoutBox) -> bool {
        // An image or a control is inline-level by its `display`, like any
        // other box: at `display: block` (or flex, grid, table) it starts a
        // block of its own and the white space beside it is at a line edge.
        // Counting every one as inline kept an 18px line between Wikipedia's
        // two block logo images. A floated or absolutely positioned one
        // keeps the old answer: it is not on the line at all, and the spaces
        // on its two sides are not handled here.
        let replaced = matches!(b.box_type, BoxType::Image { .. } | BoxType::FormControl(_));
        let in_flow = b.style.float == rustkit_css::Float::None
            && !matches!(
                b.style.position,
                rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
            );
        if replaced && in_flow && !b.style.display.is_inline_level() {
            return false;
        }
        matches!(
            b.box_type,
            BoxType::Text(_) | BoxType::Image { .. } | BoxType::FormControl(_)
        ) || (matches!(b.box_type, BoxType::Inline)
            && b.style.display == rustkit_css::Display::Inline)
            || b.style.display.is_atomic_inline()
    }

    /// Push a built child, hoisting any `<br>` out of an INLINE child into
    /// this box's child list (the continuation split of CSS 2.1 §9.2.1.1).
    ///
    /// The inline flow only closes a line for its DIRECT `LineBreak`
    /// children, so `<span>XX<br></span>` laid its break out as a 0×0
    /// nothing inside the span and the text after it stayed on the same
    /// line (WPT overflow-wrap-anywhere-005: a five-row red fixture came
    /// out as two 300px rows). `<span>a<br>b</span>` becomes
    /// `[span(a)] [br] [span(b)]`; each piece re-derives its positioning
    /// from the same computed style, and only the first keeps the element
    /// identity so the geometry oracle joins one Chrome rect to one box.
    /// Deeper nesting splits level by level: an inline parent that just
    /// received a hoisted `<br>` is itself split when ITS parent pushes it.
    pub(crate) fn push_child_hoisting_line_breaks(children: &mut Vec<LayoutBox>, child: LayoutBox) {
        if !Self::splits_inline(&child) {
            children.push(child);
            return;
        }

        let mut current = child;
        let grandchildren = std::mem::take(&mut current.children);
        let style = current.style.clone();
        let node_id = current.node_id;
        let link_href = current.link_href.clone();
        // A piece that only `<br>`s bound keeps the old rule: kept when it has content or
        // anything visible. One that a block bounds has a line only for content or the edge it
        // still carries: Chrome makes no line between two blocks, and none for an empty piece
        // whose only styling is a background (CSS 2.1 §9.4.2, an empty line box is zero-height).
        let keep = |piece: &LayoutBox, at_block: bool| {
            !piece.children.is_empty()
                || if at_block {
                    Self::has_inline_edge(&piece.style)
                } else {
                    Self::has_visible_styling(&piece.style)
                }
        };
        // The element identity rides on the first piece that is kept, so a split inline whose
        // first piece is empty (`<span><div></div>text</span>`) still has a box to report.
        let mut identity = None;
        let mut after_block = false;
        let new_piece = || {
            let mut piece = LayoutBox::new(BoxType::Inline, style.clone());
            Self::transfer_positioning(&mut piece, &style);
            piece.node_id = node_id;
            piece.link_href = link_href.clone();
            piece
        };
        let close = |children: &mut Vec<LayoutBox>,
                     mut piece: LayoutBox,
                     after: bool,
                     before: bool,
                     identity: &mut Option<Arc<rustkit_layout::ElementIdentity>>| {
            if before {
                Self::drop_inline_edge(&mut piece, false);
            }
            if keep(&piece, after || before) {
                if piece.identity.is_none() {
                    piece.identity = identity.take();
                }
                children.push(piece);
            } else if piece.identity.is_some() {
                *identity = piece.identity.take();
            }
        };

        for mut grandchild in grandchildren {
            let line_break = matches!(grandchild.box_type, BoxType::LineBreak);
            if line_break || Self::is_in_flow_block_level(&grandchild) {
                let piece = std::mem::replace(&mut current, new_piece());
                close(children, piece, after_block, !line_break, &mut identity);
                // The hoisted block is no longer under the inline's box, from which hit testing
                // reads an `<a href>`'s link: it carries the href itself, as the boxes a
                // `display: contents` anchor hoists do. A link inside it keeps its own.
                if !line_break && grandchild.link_href.is_none() {
                    grandchild.link_href = link_href.clone();
                }
                // §9.2.1.1: a block is a child of the block container, between the pieces; the
                // piece after it starts without the inline's start edge.
                children.push(grandchild);
                after_block = !line_break;
                if after_block {
                    Self::drop_inline_edge(&mut current, true);
                }
            } else {
                current.children.push(grandchild);
            }
        }
        close(children, current, after_block, false, &mut identity);
    }

    /// Whether pushing this box splits it (`push_child_hoisting_line_breaks`): an inline with a
    /// `<br>` or an in-flow block-level child.
    pub(crate) fn splits_inline(b: &LayoutBox) -> bool {
        matches!(b.box_type, BoxType::Inline)
            && b.children.iter().any(|c| {
                matches!(c.box_type, BoxType::LineBreak) || Self::is_in_flow_block_level(c)
            })
    }

    /// An in-flow block-level box: what breaks an inline around it (CSS 2.1 §9.2.1.1). A
    /// replaced box or form control with a block-level display (`<img style="display:block">`)
    /// is one; an atomic inline, a float or an absolutely positioned box is not.
    pub(crate) fn is_in_flow_block_level(b: &LayoutBox) -> bool {
        let out_of_flow = matches!(
            b.position,
            rustkit_layout::Position::Absolute | rustkit_layout::Position::Fixed
        ) || b.float != rustkit_layout::Float::None;
        if out_of_flow {
            return false;
        }
        match b.box_type {
            BoxType::Block | BoxType::AnonymousBlock => !b.style.display.is_atomic_inline(),
            BoxType::Image { .. } | BoxType::FormControl(_) => !b.style.display.is_inline_level(),
            BoxType::Inline | BoxType::Text(_) | BoxType::LineBreak => false,
        }
    }

    /// Whether an inline has a non-zero inline-axis edge (margin, border or padding on the left
    /// or right): an empty piece of a split inline that carries one still makes a line.
    pub(crate) fn has_inline_edge(style: &ComputedStyle) -> bool {
        let nonzero = |len: &rustkit_css::Length| {
            !matches!(
                len,
                rustkit_css::Length::Px(0.0) | rustkit_css::Length::Zero | rustkit_css::Length::Auto
            )
        };
        let border = |w: &rustkit_css::Length, s: rustkit_css::BorderStyle| {
            nonzero(w) && !matches!(s, rustkit_css::BorderStyle::None)
        };
        nonzero(&style.margin_left)
            || nonzero(&style.margin_right)
            || nonzero(&style.padding_left)
            || nonzero(&style.padding_right)
            || border(&style.border_left_width, style.border_left_style)
            || border(&style.border_right_width, style.border_right_style)
    }

    /// A piece of an inline split around a block (`push_child_hoisting_line_breaks`) carries the
    /// inline's start edge only on its first piece and its end edge only on its last (CSS 2.1
    /// §9.2.1.1 and `box-decoration-break: slice`). `start` drops the inline-start edge (left in
    /// `ltr`), otherwise the inline-end one. Horizontal writing modes only: in a vertical one the
    /// inline axis is top/bottom, and this still clears left/right (as `has_inline_edge` reads
    /// them); the inline layout here is horizontal-only for now.
    pub(crate) fn drop_inline_edge(piece: &mut LayoutBox, start: bool) {
        let left = start == (piece.style.direction != rustkit_css::Direction::Rtl);
        let st = &mut piece.style;
        if left {
            st.margin_left = rustkit_css::Length::Zero;
            st.padding_left = rustkit_css::Length::Zero;
            st.border_left_width = rustkit_css::Length::Zero;
        } else {
            st.margin_right = rustkit_css::Length::Zero;
            st.padding_right = rustkit_css::Length::Zero;
            st.border_right_width = rustkit_css::Length::Zero;
        }
    }

    /// CSS 2.1 §9.2.1.1: an inline whose only in-flow boxes are block-level
    /// is broken around them. It generates no line box and no strut, and
    /// its border box is the union of those blocks (a culled inline).
    /// `<x-el><div style="height:9px"></div></x-el>` is that case: the
    /// host's computed display stays `inline`, but dropping the host as an
    /// empty inline also dropped the block, so the host and the block both
    /// measured 0×0 and whatever followed slid up. Lay the host out as a
    /// block box — computed `display` is unchanged — so the blocks get a
    /// block container and the host's border box is their union.
    ///
    /// An inline that already has line content or its own box (padding,
    /// border, background, a width) is left as an inline. Those already
    /// produce a box; reboxing them would change boxes that match.
    /// The summary a `<details>` with no `<summary>` child shows (HTML
    /// §15.3.9): a block list item reading "Details", styled as a child of
    /// the details. It has no element, so script cannot reach it.
    pub(crate) fn default_details_summary(details: &ComputedStyle) -> LayoutBox {
        // `ComputedStyle::inherit_from` takes its non-inherited fields from
        // `Default` (a zero `width`, not `auto`), so start from the initial
        // style and copy the inherited ones over it, as text boxes do.
        let from = ComputedStyle::inherit_from(details);
        let mut style = ComputedStyle::new();
        style.color = from.color;
        style.copy_font_size_from(&from);
        style.font_weight = from.font_weight;
        style.font_style = from.font_style;
        style.font_stretch = from.font_stretch;
        style.font_family = from.font_family;
        style.line_height = from.line_height;
        style.text_align = from.text_align;
        style.letter_spacing = from.letter_spacing;
        style.word_spacing = from.word_spacing;
        style.text_indent = from.text_indent;
        style.text_transform = from.text_transform;
        style.white_space = from.white_space;
        style.word_break = from.word_break;
        style.overflow_wrap = from.overflow_wrap;
        style.line_break = from.line_break;
        style.direction = from.direction;
        style.writing_mode = from.writing_mode;
        style.visibility = from.visibility;
        style.pointer_events = from.pointer_events;
        style.cursor = from.cursor;
        style.display = rustkit_css::Display::Block;
        style.display_modifier = rustkit_css::DisplayModifier::ListItem;
        let mut summary = LayoutBox::new(BoxType::Block, style.clone());
        summary
            .children
            .push(LayoutBox::new(BoxType::Text("Details".to_string()), style));
        summary
    }

    pub(crate) fn rebox_culled_inline(child: &mut LayoutBox) {
        if !matches!(child.box_type, BoxType::Inline)
            || child.style.display != rustkit_css::Display::Inline
        {
            return;
        }
        // Line content (text, an inline image, an atomic inline) is found by
        // the walk below. `has_content_children` is not used: it counts every
        // image as line content, block-level ones included.
        if Self::has_visible_styling(&child.style) {
            return;
        }
        let mut saw_block = false;
        for grand in &child.children {
            let out_of_flow = matches!(
                grand.position,
                rustkit_layout::Position::Absolute | rustkit_layout::Position::Fixed
            ) || grand.float != rustkit_layout::Float::None;
            if out_of_flow {
                continue;
            }
            if !Self::is_in_flow_block_level(grand) {
                // A text run, an atomic inline, or another inline: this one
                // still has line content (or nothing we can promote).
                return;
            }
            saw_block = true;
        }
        if saw_block {
            child.box_type = BoxType::Block;
        }
    }

    /// Check if a layout box has content children (text, images, form controls).
    /// This is used to determine if an inline wrapper should be included.
    pub(crate) fn has_content_children(layout_box: &LayoutBox) -> bool {
        for child in &layout_box.children {
            match &child.box_type {
                BoxType::Text(text) => {
                    if !text.trim().is_empty() {
                        return true;
                    }
                }
                BoxType::Image { .. } | BoxType::FormControl(_) | BoxType::LineBreak => {
                    return true;
                }
                BoxType::Inline | BoxType::Block | BoxType::AnonymousBlock => {
                    // An inline-block (or inline-flex, inline-grid) that
                    // was kept is content on the line whatever it holds: a
                    // sized, empty one is an icon. Without this a `<span>`
                    // or `<a>` around only such a box was dropped with it,
                    // and a block holding nothing else went too. An
                    // absolutely or fixed positioned one is out of the flow
                    // and not on the line: the inline box around only that
                    // is empty, and keeping it gave the line a strut (a
                    // positioned badge in a link moved the next block down).
                    if child.style.display.is_atomic_inline()
                        && !matches!(
                            child.position,
                            rustkit_layout::Position::Absolute | rustkit_layout::Position::Fixed
                        )
                    {
                        return true;
                    }
                    // Recursively check children
                    if Self::has_content_children(child) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Transfer position + offsets from a computed style onto a layout box.
    /// Percent offsets resolve later (apply time) from the style itself.
    pub(crate) fn transfer_positioning(layout_box: &mut LayoutBox, style: &ComputedStyle) {
        let positioning = Self::positioning_of(style);
        Self::apply_positioning(layout_box, positioning);
    }

    /// `transfer_positioning` from the box's own style.
    pub(crate) fn transfer_own_positioning(layout_box: &mut LayoutBox) {
        let positioning = Self::positioning_of(&layout_box.style);
        Self::apply_positioning(layout_box, positioning);
    }

    /// What `transfer_positioning` reads from a style: position, the px
    /// offsets and z-index of a positioned box, float and clear.
    pub(crate) fn positioning_of(style: &ComputedStyle) -> BoxPositioning {
        let position = if positioning_disabled() {
            Position::Static
        } else {
            match style.position {
                rustkit_css::Position::Static => Position::Static,
                // Relative: laid out as Static. Entering the positioned
                // paint path (z-reorder, stacking hoist) wrecks pages whose
                // relative boxes are mere z-index anchors (about's cards)
                // until the stacking pipeline matures. The offsets are not
                // lost: layout reads `style.position` and shifts the box
                // after its static position is final
                // (`LayoutBox::apply_relative_offsets`), the paint order
                // and the display-list builder read the style the same way.
                rustkit_css::Position::Relative => Position::Static,
                rustkit_css::Position::Absolute => Position::Absolute,
                rustkit_css::Position::Fixed => Position::Fixed,
                rustkit_css::Position::Sticky => Position::Static, // sticky pipeline unproven; ledgered
            }
        };
        let mut offsets = None;
        if position != Position::Static {
            let px = |l: &Option<rustkit_css::Length>| match l {
                Some(rustkit_css::Length::Px(v)) => Some(*v),
                Some(rustkit_css::Length::Zero) => Some(0.0),
                Some(rustkit_css::Length::Rem(rem)) => Some(rem * rustkit_css::root_font_px()),
                Some(rustkit_css::Length::Em(em)) => {
                    let fs = match style.font_size {
                        rustkit_css::Length::Px(p) => p,
                        _ => 16.0,
                    };
                    Some(em * fs)
                }
                _ => None,
            };
            offsets = Some((
                [px(&style.top), px(&style.right), px(&style.bottom), px(&style.left)],
                style.z_index,
            ));
            // z-index was parsed into the computed style and never copied
            // here, so every positioned box painted at z 0: a `z-index: -1`
            // overlay (the WPT css-text "red under green" idiom) painted ON
            // TOP of the in-flow text it was meant to sit beneath. The
            // display-list builder already groups negative-z children
            // before normal flow — it only ever saw zeros. Field only, no
            // stacking-context push: the builder's grouping is what CSS 2.1
            // App. E needs here, and the context pipeline is still gated.
        }
        // float / clear were parsed nowhere, so every float laid out as a
        // block and every clearfix was a no-op.
        // CSS 2.1 §9.7: an absolutely positioned box does not float, and a
        // float is blockified.
        let float = match position {
            Position::Absolute | Position::Fixed => rustkit_css::Float::None,
            _ => style.float,
        };
        BoxPositioning {
            position,
            offsets,
            float,
            clear: style.clear,
        }
    }

    pub(crate) fn apply_positioning(layout_box: &mut LayoutBox, positioning: BoxPositioning) {
        layout_box.position = positioning.position;
        if let Some(([top, right, bottom, left], z_index)) = positioning.offsets {
            layout_box.set_offsets(top, right, bottom, left);
            layout_box.z_index = z_index;
        }
        layout_box.float = positioning.float;
        layout_box.clear = positioning.clear;
        if layout_box.float != rustkit_css::Float::None {
            if matches!(layout_box.box_type, BoxType::Inline) {
                layout_box.box_type = BoxType::Block;
            }
            // The build walk blockifies before the box exists. This catches
            // a float whose display was set later.
            layout_box.style.display = layout_box.style.display.blockified();
        }
    }

    /// A build outside `build_layout_for_view` (no view: tests and ad-hoc
    /// builds), with the engine's scripting setting.
    #[cfg(test)]
    pub(crate) fn build_layout_from_document(&self, document: &Document, external_stylesheets: &[Stylesheet]) -> LayoutBox {
        self.lctx
            .build_layout_from_document(document, external_stylesheets, self.config.javascript_enabled)
    }
}

impl layout_ctx::LayoutCtx {
    /// REBUILD-AUDIT-READS: `document` styled for `building` and built into boxes, not laid
    /// out: what a read of computed style alone needs after a script write (a forced layout's
    /// style-only mode, `Engine::forced_layout_for`). The boxes carry each element's computed
    /// style; their geometry is a build's (unset), and only the style rows of a read that is
    /// not layout-dependent are taken from them. `@container` rules answer with the sizes of the
    /// view's last layout, so the bindings ask for this build only for a read no query container
    /// can reach (`DomHost::container_reach`, per element: the element, its flat-tree ancestors
    /// and, for `innerText`, its subtree with shadow trees), and set a build whose own styles
    /// show such a container aside for a layout.
    pub(crate) fn style_document(
        &self,
        building: layout_ctx::BuildView,
        document: &Document,
        external_stylesheets: &[Stylesheet],
        javascript_enabled: bool,
    ) -> LayoutBox {
        let lay = building.lay.clone();
        rustkit_css::set_root_font_px(lay.as_ref().and_then(|l| l.root_font_px.get()).unwrap_or(16.0));
        let tree = {
            let _build_span = tracing::info_span!("style_only_build").entered();
            let _build_time = time_stage(Stage::Build);
            self.with_building(building, || {
                self.build_layout_from_document(document, external_stylesheets, javascript_enabled)
            })
        };
        if let (Some(lay), Some(facts)) = (lay.as_ref(), container_query::take_build_facts()) {
            if facts.replayed() {
                lay.container_replays.set(lay.container_replays.get() + 1);
            }
            lay.container_facts.borrow_mut().absorb(facts);
        }
        tree
    }

    /// Build `document` for `building` and lay it out in a `bounds`
    /// viewport: the box tree a relayout paints, and the one a forced
    /// layout measures.
    pub(crate) fn lay_out_document(
        &self,
        building: layout_ctx::BuildView,
        prior: Option<LayoutBox>,
        document: &Document,
        external_stylesheets: &[Stylesheet],
        javascript_enabled: bool,
        bounds: (u32, u32),
    ) -> LayoutBox {
        let lay = building.lay.clone();
        // PASS-MEMO (TEXT-RELAYOUT): this view's layout pass starts; text it wraps as it did in its
        // last pass is not shaped again.
        rustkit_layout::begin_layout_pass(building.id.0);
        // ROOT-REM: this view's `rem` (from its last build) until this build styles `<html>`:
        // a reused or kept tree is laid out with it.
        rustkit_css::set_root_font_px(lay.as_ref().and_then(|l| l.root_font_px.get()).unwrap_or(16.0));
        // INC5 stage 2: a script-mutation relayout whose dirty set changed no
        // style and no box (`relayout`) keeps the last layout without a build.
        let skip_hint = lay.as_ref().is_some_and(|l| l.incremental_skip_build.replace(false));
        if skip_hint && incremental_layout::mode() == incremental_layout::Mode::On {
            if let Some(tree) = lay.as_ref().and_then(|l| self.skipped_build(l, bounds)) {
                return tree;
            }
        }
        // CQ-UNITS: whether this pass parses a `cq*` unit with no walk to ask.
        rustkit_css::take_cq_unresolved();
        let mut root_box = self.lay_out_document_pass(
            building.clone(),
            prior,
            document,
            external_stylesheets,
            javascript_enabled,
            bounds,
            skip_hint,
        );
        // CQ1 (css-contain-3 §6.1): an `@container` query is answered with
        // its container's laid-out content box, which the cascade cannot
        // know before layout. The build answers with the sizes of the
        // view's last layout; when this layout moved one, build and lay out
        // again with the new sizes. A resize starts from the old sizes and
        // settles the same way. Two more passes at most: a container whose
        // size follows the rules it switches would otherwise never settle,
        // and it keeps the last answer, as a later relayout would.
        //
        // A chain of more than two nested containers, each sized by the
        // answer of the one outside it, can need more passes than that: the
        // layout returns after the cap and the next relayout goes on from
        // the sizes it stored. Such a layout is counted
        // (`ViewLayout::container_unsettled`) and logged, so an oscillation
        // shows instead of quietly tripling every relayout.
        if let Some(lay) = lay.as_ref() {
            if let Some(facts) = container_query::take_build_facts() {
                if facts.replayed() {
                    lay.container_replays.set(lay.container_replays.get() + 1);
                }
                lay.container_facts.borrow_mut().absorb(facts);
            }
            for pass in 0..=2 {
                // CQ-UNITS: a pass that met a `cq*` unit the sheet scan did
                // not (an inline style) resolved it against the viewport;
                // this document's builds run the walk from now on, starting
                // with another pass.
                let unwalked_cq = rustkit_css::take_cq_unresolved()
                    && !lay.container_rules.get()
                    && !lay.cq_units_seen.replace(true);
                if !lay.container_rules.get() && !unwalked_cq {
                    break;
                }
                let mut sizes = container_query::MeasuredContainers::new();
                collect_container_sizes(&root_box, &lay.container_facts.borrow().measured_nodes(), &mut sizes);
                // CQ3: only a size that changes an answer the build gave
                // is worth another build and layout. The new sizes are
                // stored either way; the next build answers with them.
                let moved = lay
                    .container_facts
                    .borrow()
                    .answers_change(&lay.container_sizes.borrow(), &sizes)
                    || unwalked_cq;
                *lay.container_sizes.borrow_mut() = sizes;
                if !moved {
                    break;
                }
                if pass == 2 {
                    lay.container_unsettled.set(lay.container_unsettled.get() + 1);
                    debug!("container query sizes still moving after the pass cap");
                    break;
                }
                lay.container_passes.set(lay.container_passes.get() + 1);
                // A build that starts later goes through `for_build` (BV1).
                // Nothing moves the focus between these passes today (every
                // writer of `focused_node` needs `&mut Engine`), so this
                // reads the same focus; it keeps the rule in one place.
                root_box = self.lay_out_document_pass(
                    building.for_build(),
                    None,
                    document,
                    external_stylesheets,
                    javascript_enabled,
                    bounds,
                    false,
                );
                if let Some(facts) = container_query::take_build_facts() {
                    if facts.replayed() {
                    lay.container_replays.set(lay.container_replays.get() + 1);
                }
                lay.container_facts.borrow_mut().absorb(facts);
                }
            }
        }
        root_box
    }

    /// TREE-REUSE (PR 3): the box tree of `document` built from the tree the view's last build kept
    /// (`script_unlaid`) by building only the elements in `written` (the relayout's dirty set, its
    /// topmost ones as roots) and putting each where its old box was. A box that came is inserted
    /// among its parent's boxes and one that went is removed, only where the parent's children
    /// are all element boxes at block level, so no anonymous box would have to change. `None`
    /// (the caller builds in full) for anything else; the kept tree is used up either way.
    /// The kept tree's inline svgs (`Image` boxes keyed `inline-svg:`) whose key is not their
    /// styled markup's now (`inline_svg_key_for`, through the pre-pass memo).
    pub(crate) fn stale_inline_svgs(&self, tree: &LayoutBox, document: &Document) -> Vec<usize> {
        fn walk(lctx: &layout_ctx::LayoutCtx, b: &LayoutBox, document: &Document, out: &mut Vec<usize>) {
            if let (BoxType::Image { url, .. }, Some(raw)) = (&b.box_type, b.node_id) {
                if url.starts_with("inline-svg:") {
                    let stale = document
                        .get_node(rustkit_dom::NodeId::new(raw))
                        .is_some_and(|svg| lctx.inline_svg_key_for(&svg) != *url);
                    if stale {
                        out.push(raw);
                    }
                }
            }
            for child in &b.children {
                walk(lctx, child, document, out);
            }
        }
        let mut out = Vec::new();
        walk(self, tree, document, &mut out);
        out
    }

    pub(crate) fn spliced_build(
        &self,
        lay: &layout_ctx::ViewLayout,
        document: &Document,
        external_stylesheets: &[Stylesheet],
        javascript_enabled: bool,
        written: &[usize],
    ) -> Option<LayoutBox> {
        let miss = |why: &str| {
            debug!(why, "Kept box tree: a full build");
            LAST_SPLICE_MISS.with(|last| *last.borrow_mut() = why.to_string());
            SPLICE_OUTCOME.with(|o| *o.borrow_mut() = format!("miss:{}", why.replace(' ', "_")));
            None
        };
        let Some(mut tree) = lay.script_unlaid.borrow_mut().take() else {
            return miss("no kept tree");
        };
        // A running transition or animation moves boxes no write reached: their kept boxes hold
        // last frame's values (#1246 R1 item 1, carried into the splice).
        if lay.animations.borrow().running() || lay.animations.borrow().svg_moving() {
            return miss("animations running");
        }
        // One that moved while the kept tree was built may have moved on or ended since, in frames
        // no build saw (a paint-only animation frame patches the laid-out tree, not the kept one):
        // the boxes no write reaches would keep its value (#1247 R1 item 2).
        if lay.script_unlaid_animated.get() {
            return miss("the kept tree was built while animations ran");
        }
        // `running()` covers CSS transitions and animations only. A script animation is applied
        // from the view's script layer, and can start, move or fill in frames no build saw: any
        // write to that layer since the kept tree was built refuses it (#1247 delta R1).
        if lay.animated.borrow().generation != lay.script_unlaid_generation.get() {
            return miss("script animations moved since the kept tree was built");
        }
        // An image that arrived since the kept tree was built: its kept box has the natural size of
        // before (BOXES-DIFF receipt: 150x150 spliced, 184x184 built, one live capture of two).
        if self.image_generation() != lay.script_unlaid_images.get() {
            return miss("an image arrived since the kept tree was built");
        }
        // RETAINED-STYLES-SPLICE cluster A: a written element an ancestor's one box draws is built
        // as that ancestor.
        let mut drawn_by: Vec<usize> = Vec::with_capacity(written.len());
        for raw in written {
            let raw = drawing_ancestor(document, *raw).unwrap_or(*raw);
            if !drawn_by.contains(&raw) {
                drawn_by.push(raw);
            }
        }
        // Cluster D: a kept inline svg whose paint moved with no write reaching it (a `:focus` or
        // `:hover` paint rule, the paint map of another build's element state) is built again: its
        // kept box holds the key, and so the raster, of its old styled markup.
        for raw in self.stale_inline_svgs(&tree, document) {
            if !drawn_by.contains(&raw) {
                drawn_by.push(raw);
            }
        }
        let plan = match restyle_plan(document, &drawn_by) {
            Ok(plan) => plan,
            Err(why) => return miss(why),
        };
        for root in &plan.roots {
            let is_element = document
                .get_node(rustkit_dom::NodeId::new(*root))
                .is_some_and(|n| matches!(n.node_type, NodeType::Element { .. }));
            if !is_element {
                return miss("a written node is not an element");
            }
        }
        RESTYLE_BUILD.with(|build| {
            *build.borrow_mut() = Some(RestyleBuild {
                path: plan.path,
                roots: plan.roots.iter().copied().collect(),
                pending: plan.pending,
                found: HashMap::new(),
                dropped: Default::default(),
                refused: None,
                walked: 0,
                reached: Default::default(),
            })
        });
        self.build_layout_from_document(document, external_stylesheets, javascript_enabled);
        let Some(build) = RESTYLE_BUILD.with(|build| build.borrow_mut().take()) else {
            return miss("no restyle build");
        };
        if let Some(why) = build.refused {
            return miss(why);
        }
        // Backstop for any other way the plan's path and the build's walk differ: a root with a
        // kept box that the build never reached has no fresh box, and is not one whose box went.
        if plan.roots.iter().any(|root| !build.reached.contains(root) && box_of_node(&tree, *root).is_some()) {
            return miss("a root the build did not reach");
        }
        let mut found = build.found;
        // A root whose box its parent's build drops has no box in a full build: it splices as one
        // whose box went (BOXES-DIFF, board report.html's emptied `#error-container`).
        for root in &build.dropped {
            found.remove(root);
        }
        let mut next_id = max_element_id(&tree) + 1;
        let block_level = |b: &LayoutBox| {
            !b.style.display.is_inline_level() && b.style.display != rustkit_css::Display::Contents
        };
        let list_item = |b: &LayoutBox| b.style.display_modifier == rustkit_css::DisplayModifier::ListItem;
        // A parent whose boxes are its element children at block level, in a block box, none of
        // them a list item: a list item that comes or goes renumbers the ones after it, which no
        // write reached (#1247 R1 item 1).
        //
        // CSS counters (`counter-reset`/`-increment`/`-set`, `counter()` in `content`) number
        // later boxes the same way, and anywhere in the document. RustKit computes and draws none
        // of them yet (`rustkit_css::content::content_string`); when it does, a box that comes or
        // goes, or a written box whose counter properties changed, must refuse the splice the same
        // way when the kept tree uses counters. `counters_do_not_compute_yet_so_the_splice_need_not_refuse_them`
        // (mm_count_change_tests) fails when `counter()` starts to compute, to send you here.
        let plain_parent = |b: &LayoutBox| {
            matches!(b.box_type, BoxType::Block)
                && block_level(b)
                && b.children.iter().all(|c| c.node_id.is_some() && block_level(c) && !list_item(c))
        };
        // Count the kept tree once for a batch of inline edits. Each root
        // used to scan the whole page looking for split inline fragments.
        let mut counts = None;
        for root in &plan.roots {
            // An inline split around a block or <br> has pieces outside
            // its first box. Check against the original tree before editing it.
            if found.get(root).is_some_and(|b| b.node_id.is_some())
                && box_of_node(&tree, *root).is_some_and(|k| matches!(k.box_type, BoxType::Inline))
                && kept_boxes_outside_the_root(&tree, document, *root, &mut counts)
            {
                return miss("an inline the kept tree split around a block or a line break");
            }
        }
        let mut numbering = lay.forced_numbering.borrow_mut();
        if let Some(target) = numbering.as_ref().and_then(|numbers| numbers.resize) {
            if plan.roots.as_slice() != [target] {
                return miss("a size write also affected other boxes");
            }
        }
        for root in &plan.roots {
            let fresh = found.remove(root).filter(|f| f.node_id.is_some());
            // Either side: a contents box's children are boxes of its parent, which the splice of
            // the root's own box neither adds nor takes away (cluster E, chatgpt: a kept contents
            // box's children stayed beside the new block).
            let kept = box_of_node(&tree, *root);
            let kept_contents = match kept {
                Some(k) => k.style.display == rustkit_css::Display::Contents,
                // No box of its own, but its children's boxes kept: it was a contents box.
                None => document.get_node(rustkit_dom::NodeId::new(*root)).is_some_and(|node| {
                    node.children().iter().filter(|c| c.is_element()).any(|c| box_of_node(&tree, c.id.raw()).is_some())
                }),
            };
            if kept_contents || fresh.as_ref().is_some_and(|f| f.style.display == rustkit_css::Display::Contents) {
                return miss("display: contents");
            }
            let had = kept.is_some();
            if let Some(numbers) = numbering.as_mut().filter(|n| n.append.is_some()) {
                if had || numbers.append != Some(*root) || plan.roots.len() != 1
                    || fresh.and_then(|b| numbers.append_child(document, &mut tree, *root, b, next_id - 1)).is_none()
                {
                    return miss("append changed the existing boxes");
                }
                continue;
            }
            if numbering.is_some() && (!had || fresh.is_none()) {
                return miss("a numbered edit changed box presence");
            }
            match (had, fresh) {
                (false, None) => {}
                (true, Some(mut fresh)) => {
                    let Some(kept) = box_of_node_mut(&mut tree, *root) else {
                        return miss("no kept box");
                    };
                    if kept.style.display.is_inline_level() != fresh.style.display.is_inline_level()
                        || kept.style.display == rustkit_css::Display::Contents
                    {
                        return miss("a box changed level");
                    }
                    if list_item(kept) != list_item(&fresh) {
                        return miss("a box became or stopped being a list item");
                    }
                    if let Some(numbers) = numbering.as_mut() {
                        if numbers.replace(*root, kept, &mut fresh).is_none() {
                            return miss("changed element numbering");
                        }
                    } else {
                        number_spliced_boxes(&mut fresh, Some(kept), &mut next_id);
                    }
                    *kept = fresh;
                }
                (true, None) => {
                    let Some(parent) = document.get_node(rustkit_dom::NodeId::new(*root)).and_then(|n| flat_parent(&n)) else {
                        return miss("no parent");
                    };
                    let Some(parent_box) = box_of_node_mut(&mut tree, parent.id.raw()) else {
                        return miss("no parent box");
                    };
                    if !plain_parent(parent_box) {
                        return miss("a box went from a parent with anonymous or inline boxes");
                    }
                    let Some(at) = parent_box.children.iter().position(|c| c.node_id == Some(*root)) else {
                        return miss("a box went from under another box");
                    };
                    parent_box.children.remove(at);
                }
                (false, Some(mut fresh)) => {
                    let Some(node) = document.get_node(rustkit_dom::NodeId::new(*root)) else {
                        return miss("no node");
                    };
                    let Some(parent) = flat_parent(&node) else {
                        return miss("no parent");
                    };
                    if !block_level(&fresh) {
                        return miss("an inline box came");
                    }
                    if list_item(&fresh) {
                        return miss("a list item came");
                    }
                    // After the box of the nearest earlier sibling that has one.
                    let siblings = parent.flat_children();
                    let before: Vec<usize> = siblings
                        .iter()
                        .take_while(|c| c.id.raw() != *root)
                        .map(|c| c.id.raw())
                        .collect();
                    let Some(parent_box) = box_of_node_mut(&mut tree, parent.id.raw()) else {
                        return miss("no parent box");
                    };
                    if !plain_parent(parent_box) {
                        return miss("a box came into a parent with anonymous or inline boxes");
                    }
                    let at = before
                        .iter()
                        .rev()
                        .find_map(|raw| parent_box.children.iter().position(|c| c.node_id == Some(*raw)))
                        .map_or(0, |i| i + 1);
                    number_spliced_boxes(&mut fresh, None, &mut next_id);
                    parent_box.children.insert(at, fresh);
                }
            }
        }
        // Cluster B: the kept boxes' identity selectors under a class, id or child-list write.
        refresh_identities(&mut tree, document, &lay.splice_identity.borrow());
        if let Some(numbers) = numbering.as_mut() {
            numbers.finish(&mut tree);
        } else {
            number_in_document_order(&mut tree);
        }
        SPLICE_OUTCOME.with(|o| *o.borrow_mut() = "hit".to_string());
        #[cfg(test)]
        SPLICES.with(|c| c.set(c.get() + 1));
        Some(tree)
    }

    /// One build and layout of `document` (`lay_out_document`).
    pub(crate) fn lay_out_document_pass(
        &self,
        building: layout_ctx::BuildView,
        prior: Option<LayoutBox>,
        document: &Document,
        external_stylesheets: &[Stylesheet],
        javascript_enabled: bool,
        bounds: (u32, u32),
        skip_hint: bool,
    ) -> LayoutBox {
        let lay = building.lay.clone();
        // The document element itself has no box to compare for rem changes.
        let prior_root_font = lay.as_ref().and_then(|l| l.root_font_px.get());
        // Build layout tree from DOM with tracing
        // PR 3: the relayout's own build may build only what its script writes reached and splice
        // it into the tree the last build kept.
        // A removal may consume the saved tree without retaining a new one.
        let splice = lay.as_ref().and_then(|lay| lay.splice_roots.borrow_mut().take());
        let splicing = splice.is_some() && SCRIPT_SPLICE_ACTIVE.with(std::cell::Cell::get);
        let mut spliced_single = false;
        let root_box = {
            let _build_span = tracing::info_span!("build_layout_tree").entered();
            let _build_time = time_stage(Stage::Build);
            self.with_building(building, || {
                let spliced = match (splice, lay.as_ref()) {
                    (Some(written), Some(lay)) => {
                        self.spliced_build(lay, document, external_stylesheets, javascript_enabled, &written)
                    }
                    _ => None,
                };
                // BOXES-DIFF: with the box tree kept, a full build numbers its elements as a splice
                // does (`number_in_document_order`: in tree order, one number per element with a
                // box). The build itself numbers each element's box as it builds it, also boxes a
                // parent then drops (an empty block, a `display: contents` element), so its numbers
                // have gaps a splice cannot know of: the same element read 4 spliced and 5 built,
                // and what compares numbers between builds saw a different number for one element.
                let full_build = || {
                    work_counters::count(|c| c.full_builds += 1);
                    let mut tree = self.build_layout_from_document(document, external_stylesheets, javascript_enabled);
                    if retained_styles_mode().keeps_boxes() || splicing {
                        number_in_document_order(&mut tree);
                    }
                    tree
                };
                let verify = retained_styles_mode() == RetainedStyles::BoxesVerify
                    || (splicing && script_splice_mode() == ScriptSplice::Verify);
                match spliced {
                    Some(spliced) if verify => {
                        // What the animation state's sweep would drop if the build ended with the
                        // splice, as `with_building` decides it (#1257 delta R1): the comparison
                        // build below visits every element, so the real sweep never shows it.
                        let would_sweep = lay.as_ref().map_or_else(Vec::new, |lay| {
                            lay.animations.borrow().would_sweep(layout_ctx::build_was_partial(false))
                        });
                        let full = full_build();
                        let note_difference = |difference: String| {
                            let total = SPLICE_DIFFERENCES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                            tracing::error!(%difference, total, "Kept box tree: the splice differs from a full build");
                            #[cfg(test)]
                            {
                                SPLICE_MISMATCHES.with(|c| c.set(c.get() + 1));
                                eprintln!("SPLICE-DIFF {difference}");
                            }
                        };
                        if let Some(difference) = first_box_difference(&spliced, &full, &mut Vec::new()) {
                            note_difference(difference);
                        }
                        // Before-change values the splice's sweep drops of elements that are
                        // still there (the full build visited them): their next style change
                        // would start no transition.
                        let lost = lay.as_ref().map_or(0, |lay| {
                            let animations = lay.animations.borrow();
                            would_sweep.iter().filter(|node| animations.visited_this_build(**node)).count()
                        });
                        if lost > 0 {
                            note_difference(format!(
                                "the splice's sweep drops the before-change values of {lost} elements still styled"
                            ));
                        }
                        full
                    }
                    Some(spliced) => {
                        spliced_single = true;
                        spliced
                    }
                    None => full_build(),
                }
            })
        };
        // LPF1: the tree as built, before layout writes into it, for script paint writes to
        // compare their elements with; dropped when no such writes asked for it.
        if let Some(lay) = lay.as_ref() {
            // A forced layout can also keep the tree for the next localized edit.
            let forced = lay.keep_forced_tree_now.get();
            lay.forced_splice_stamp.borrow_mut().take();
            let keep = forced || (lay.want_script_unlaid.get() && lay.retain_script_unlaid_now.get());
            lay.script_unlaid_unpublished.set(keep && forced);
            lay.script_unlaid_animated
                .set(keep && (lay.animations.borrow().running() || lay.animations.borrow().svg_moving()));
            lay.script_unlaid_generation.set(lay.animated.borrow().generation);
            lay.script_unlaid_images.set(self.image_generation());
            if forced && spliced_single && prior_root_font == lay.root_font_px.get()
                && !lay.container_rules.get() && !lay.cq_units_seen.get()
                && incremental_layout::mode() == incremental_layout::Mode::Off
                && forced_reuse::animations_refuse(lay).is_none()
            {
                if let Some(laid) = forced_reuse::local_resize(lay, &root_box) {
                    *lay.script_unlaid.borrow_mut() = Some(root_box);
                    return laid;
                }
            }
            if let Some(mut laid) = prior {
                if keep && !forced && !lay.container_rules.get() && !lay.cq_units_seen.get()
                    && root_restyle::replayed(lay) && prior_root_font == lay.root_font_px.get()
                    && forced_reuse::animations_refuse(lay).is_none()
                    && root_restyle::repaint(&mut laid, &root_box)
                {
                    // Keep the new pre-layout tree for the next subtree edit.
                    // The old layout already has the final viewport dimensions.
                    *lay.script_unlaid.borrow_mut() = Some(root_box);
                    lay.layout_builds.set(lay.layout_builds.get() + 1);
                    lay.script_walked.set(Some(lay.last_build_elements.get() as usize));
                    return laid;
                }
            }
            *lay.script_unlaid.borrow_mut() = keep.then(|| root_box.clone());
        }

        // Layout computation
        let mut root_box = root_box;
        // CH2.E7: an `overflow: auto` box with a styled (classic) scrollbar
        // takes the bar's width only once it overflows, and the root's bar
        // narrows the initial containing block. Both are known after a
        // layout: lay out again from the unlaid tree, with the marks, until
        // nothing new overflows. Only trees with such a bar pay for it.
        let root_bar = root_scrollbar_width(&root_box);
        // The bars the last layout of this view showed are shown from the
        // start (`ViewLayout::scrollbar_marks`).
        let remembered = lay.as_ref().map(|l| l.scrollbar_marks.borrow().clone()).unwrap_or_default();
        root_box.apply_scrollbar_marks(&remembered);
        let root_remembered = lay.as_ref().is_some_and(|l| l.root_scrollbar.get());
        let unlaid = (root_box.may_mark_scrollbars() || root_bar > 0.0).then(|| root_box.clone());
        let root_bar_always = root_bar > 0.0
            && (root_remembered || root_box.style.overflow_y == rustkit_css::Overflow::Scroll);
        let mut cb_width = bounds.0 as f32 - if root_bar_always { root_bar } else { 0.0 };
        // INC5 (`docs/design/INCREMENTAL_LAYOUT_PLAN.md`): lay out only what
        // changed since this view's last layout, when the flag is on and the
        // change is a case the incremental path takes. Verify lays out in
        // full anyway and compares.
        use incremental_layout::Mode as IncMode;
        let inc_mode = if lay.is_some() { incremental_layout::mode() } else { IncMode::Off };
        let mut inc_key = incremental_layout::Key {
            bounds,
            cb_width,
            fonts: rustkit_layout::webfonts::generation(),
            root_font: rustkit_css::root_font_px().to_bits(),
        };
        let mut incremental: Option<LayoutBox> = None;
        let mut unchanged = false;
        let mut diffed = false;
        if let (IncMode::Verify | IncMode::On, Some(lay)) = (inc_mode, lay.as_ref()) {
            let previous = lay.incremental_layout.borrow_mut().take();
            let mut stats = lay.incremental_stats.borrow_mut();
            stats.attempts += 1;
            match previous {
                None => stats.fallback("no_retained"),
                Some(prev) if prev.key != inc_key => stats.fallback("key_changed"),
                Some(mut prev) => match prev.take_laid(&mut stats) {
                    None => stats.fallback("laid_not_kept"),
                    Some(mut laid) => {
                        let _layout_time = time_stage(Stage::Layout);
                        diffed = true;
                        let relaid = rustkit_layout::incremental::relayout(&prev.unlaid, &root_box, &mut laid)
                            .and_then(|done| {
                                // The full pass's overflow pass (CH2.E7) on
                                // the incremental tree: a styled bar that
                                // comes or goes, or the root's, is the full
                                // layout's second pass; anything else and
                                // the incremental tree is what one pass
                                // gives (its scroll extents are its
                                // children's, spliced).
                                if unlaid.is_some()
                                    && scrollbar_pass_again(
                                        &laid,
                                        &remembered,
                                        root_bar,
                                        root_remembered,
                                        cb_width,
                                        bounds,
                                    )
                                {
                                    return Err("scrollbar_changed");
                                }
                                Ok(done)
                            });
                        match relaid {
                            Ok(done) => {
                                stats.visits += done.visits;
                                stats.last_diff_ms = done.diff_ms;
                                stats.last_visits = done.visits;
                                stats.last_moved = done.moved;
                                if done.roots.is_empty() {
                                    unchanged = true;
                                    stats.unchanged += 1;
                                    stats.last = format!("unchanged(compared={})", done.compared);
                                } else {
                                    stats.relaid += 1;
                                    stats.roots += done.roots.len() as u32;
                                    stats.hoists += done.hoists;
                                    stats.bounded += done.bounded;
                                    stats.last = format!(
                                        "relaid(roots={} hoists={} bounded={} visits={} moved={} compared={} delta={:.1})",
                                        done.roots.len(),
                                        done.hoists,
                                        done.bounded,
                                        done.visits,
                                        done.moved,
                                        done.compared,
                                        done.delta
                                    );
                                }
                                incremental = Some(laid);
                            }
                            Err(why) => stats.fallback(why),
                        }
                    }
                },
            }
            if skip_hint && diffed && !unchanged {
                // Verify (or a fallback) with a skip hint: the build the hint
                // would have skipped must have changed nothing.
                stats.skip_violations += 1;
                stats.last_violation = stats.last.clone();
                warn!(outcome = %stats.last, "incremental layout: skip hint, but the build changed");
                #[cfg(test)]
                if incremental_layout::panic_on_mismatch() && incremental.is_some() {
                    panic!("incremental layout: build skip hinted, but the tree changed ({})", stats.last);
                }
            }
        }
        let use_incremental = inc_mode == IncMode::On && incremental.is_some();
        // The unlaid tree the next layout diffs against.
        let mut retain_unlaid = None;
        let mut passes = 0;
        if use_incremental {
            retain_unlaid = Some(std::mem::replace(&mut root_box, incremental.take().expect("incremental tree")));
            passes = 1;
        } else if inc_mode != IncMode::Off {
            retain_unlaid = Some(root_box.clone());
        }
        for pass in 0..4 {
            if use_incremental {
                break;
            }
            if pass > 0 {
                let Some(unlaid) = unlaid.as_ref() else { break };
                let mut marks = HashMap::new();
                root_box.collect_scrollbar_marks(&mut marks);
                let fresh = unlaid.clone();
                fresh.apply_scrollbar_marks(&marks);
                root_box = fresh;
            }
            passes += 1;
        // Height 0: layout_block_children uses content.height as the
        // cursor, so children start at y=0, not y=viewport_height.
        let containing_block = Dimensions {
            content: Rect::new(0.0, 0.0, cb_width.max(0.0), 0.0),
            ..Default::default()
        };
        {
            let _layout_span = tracing::info_span!("layout_compute").entered();
            let _layout_time = time_stage(Stage::Layout);
            // Set viewport dimensions for vh/vw unit resolution
            root_box.set_viewport(bounds.0 as f32, bounds.1 as f32);
            // Root establishes the initial BFC: lay out through the margin-collapse
            // path so sibling margins collapse per CSS 2.1 §8.3.1. The plain
            // layout() path stacks margins additively (gap = bottom + top), which
            // ran every text page taller than Chrome.
            let mut margin_context = rustkit_layout::MarginCollapseContext::new();
            // The root element's margins never collapse with its children's
            // (CSS 2.1 §8.3.1): body's top margin (and the h1 chain under it)
            // collapses with body's siblings and stays under html's top edge.
            margin_context.children_are_formatting_roots = true;
            let mut float_context = rustkit_layout::FloatContext::new();
            root_box.layout_with_collapse(
                &containing_block,
                &mut margin_context,
                &mut float_context,
            );
        }
            if unlaid.is_none() {
                break;
            }
            let mut again = root_box.mark_overflowing_scrollbars(pass == 0 && !remembered.is_empty());
            let root_overflows = root_box.dimensions.margin_box().height > bounds.1 as f32 + 0.5;
            if root_bar > 0.0
                && cb_width >= bounds.0 as f32
                && root_overflows
                && !matches!(root_box.style.overflow_y, rustkit_css::Overflow::Hidden | rustkit_css::Overflow::Clip)
            {
                cb_width = bounds.0 as f32 - root_bar;
                again = true;
            } else if pass == 0
                && root_remembered
                && !root_overflows
                && root_box.style.overflow_y != rustkit_css::Overflow::Scroll
                && cb_width < bounds.0 as f32
            {
                // The document no longer overflows: the remembered bar goes.
                cb_width = bounds.0 as f32;
                again = true;
            }
            if !again {
                break;
            }
            if pass == 3 {
                // The last pass found a bar still to show: the marks stored below were not laid
                // out with (the next layout starts from them).
                if let Some(lay) = lay.as_ref() {
                    lay.scrollbars_unsettled.set(lay.scrollbars_unsettled.get() + 1);
                }
                debug!("styled scrollbars still appearing after the pass cap");
            }
        }
        // More than one pass: the next layout starts from this one's marks
        // and root bar (`remembered`), so its unlaid tree is the last pass's.
        if passes > 1 && retain_unlaid.is_some() {
            if let Some(unlaid) = unlaid.as_ref() {
                let mut marks = HashMap::new();
                root_box.collect_scrollbar_marks(&mut marks);
                let last = unlaid.clone();
                last.apply_scrollbar_marks(&marks);
                retain_unlaid = Some(last);
                inc_key.cb_width = cb_width;
            }
        }
        if let Some(lay) = lay.as_ref() {
            lay.layout_passes.set(lay.layout_passes.get() + passes);
            lay.layout_builds.set(lay.layout_builds.get() + 1);
        }
        work_counters::count(|c| c.layout_passes += passes as u64);
        if let (Some(lay), true) = (lay.as_ref(), unlaid.is_some()) {
            let mut marks = HashMap::new();
            root_box.collect_scrollbar_marks(&mut marks);
            *lay.scrollbar_marks.borrow_mut() = marks;
            lay.root_scrollbar.set(cb_width < bounds.0 as f32);
        }
        if let Some(lay) = lay.as_ref() {
            if let Some(incremental) = incremental.as_ref() {
                // Verify: the incremental tree against the full one, box by box.
                let (count, shown) = rustkit_layout::incremental::compare_rects(incremental, &root_box, 8);
                let mut stats = lay.incremental_stats.borrow_mut();
                if count > 0 {
                    stats.mismatches += count as u32;
                    stats.mismatched_layouts += 1;
                    warn!(mismatches = count, first = ?shown, outcome = %stats.last, "incremental layout verify mismatch");
                    #[cfg(test)]
                    if incremental_layout::panic_on_mismatch() {
                        panic!("incremental layout verify: {count} boxes differ ({}): {shown:?}", stats.last);
                    }
                }
            }
            if let Some(unlaid) = retain_unlaid {
                // The tree the view publishes is kept (`adopt`), not a copy.
                *lay.incremental_layout.borrow_mut() = Some(incremental_layout::Retained {
                    key: inc_key,
                    unlaid,
                    laid: incremental_layout::Laid::Pending,
                    raw: Default::default(),
                });
            }
        }
        let raw = finish_root(&mut root_box, bounds);
        if let Some(lay) = lay.as_ref() {
            if let Some(retained) = lay.incremental_layout.borrow_mut().as_mut() {
                retained.raw = raw;
            }
        }
        root_box
    }

    /// INC5 stage 2: the last layout again, without a build, when the view
    /// keeps it under the same key and nothing animates.
    pub(crate) fn skipped_build(&self, lay: &Rc<layout_ctx::ViewLayout>, bounds: (u32, u32)) -> Option<LayoutBox> {
        // A2.2: a moving svg paint is in the svg's raster key, which the
        // kept layout holds as of its build.
        if lay.animations.borrow().running() || lay.animations.borrow().svg_moving() {
            return None;
        }
        let mut slot = lay.incremental_layout.borrow_mut();
        let retained = slot.as_mut()?;
        let key = incremental_layout::Key {
            bounds,
            cb_width: bounds.0 as f32,
            fonts: rustkit_layout::webfonts::generation(),
            root_font: lay.root_font_px.get().unwrap_or(16.0).to_bits(),
        };
        if retained.key != key {
            return None;
        }
        let mut stats = lay.incremental_stats.borrow_mut();
        let mut tree = retained.take_laid(&mut stats)?;
        stats.attempts += 1;
        stats.skipped_builds += 1;
        stats.last_visits = 0;
        stats.last_moved = 0;
        stats.last = "skipped_build".into();
        drop(stats);
        lay.layout_passes.set(lay.layout_passes.get() + 1);
        lay.layout_builds.set(lay.layout_builds.get() + 1);
        retained.raw = finish_root(&mut tree, bounds);
        Some(tree)
    }
}

/// The root post-passes: an empty body fills the viewport, and the root
/// (canvas) box covers it. Returns what they changed, so the incremental
/// path can take the tree back as layout left it.
/// Whether the overflow pass after a first layout pass would ask for
/// another (`lay_out_document`'s loop at pass 0): a styled bar marked or
/// unmarked, or the root's bar shown or dropped.
pub(crate) fn scrollbar_pass_again(
    tree: &LayoutBox,
    remembered: &HashMap<usize, (bool, bool)>,
    root_bar: f32,
    root_remembered: bool,
    cb_width: f32,
    bounds: (u32, u32),
) -> bool {
    if tree.mark_overflowing_scrollbars(!remembered.is_empty()) {
        return true;
    }
    let root_overflows = tree.dimensions.margin_box().height > bounds.1 as f32 + 0.5;
    (root_bar > 0.0
        && cb_width >= bounds.0 as f32
        && root_overflows
        && !matches!(tree.style.overflow_y, rustkit_css::Overflow::Hidden | rustkit_css::Overflow::Clip))
        || (root_remembered
            && !root_overflows
            && tree.style.overflow_y != rustkit_css::Overflow::Scroll
            && cb_width < bounds.0 as f32)
}

pub(crate) fn finish_root(root_box: &mut LayoutBox, bounds: (u32, u32)) -> incremental_layout::RawRoot {
    let mut raw = incremental_layout::RawRoot {
        root: (root_box.dimensions.content.width, root_box.dimensions.content.height),
        body_height: None,
    };

    // Ensure body element fills viewport (common browser behavior)
    // If body has zero or minimal height, extend it to viewport height
    if !root_box.children.is_empty() {
        let body_box = &mut root_box.children[0];
        if body_box.dimensions.content.height < 1.0 {
            // Body is empty or has no content - fill viewport
            raw.body_height = Some(body_box.dimensions.content.height);
            body_box.dimensions.content.height = bounds.1 as f32;
            debug!(
                "Extended empty body to fill viewport height: {}px",
                bounds.1
            );
        }
    }

    // The root (canvas) box always covers the FULL viewport: its
    // background is the CSS canvas background (§14.2, set at build from
    // html/body), which must paint to the viewport edges even when the
    // page content is shorter.
    root_box.dimensions.content.width =
        root_box.dimensions.content.width.max(bounds.0 as f32);
    root_box.dimensions.content.height = root_box
        .dimensions
        .content
        .height
        .max(bounds.1 as f32);
    raw
}

/// RO-TICK-FORCED-LAYOUT: builds that keep walking the hidden subtrees after
/// the page last read one of their styles. Long enough to cover a reader that
/// skips a few turns; short enough that a page that read once stops paying.
pub(crate) const HIDDEN_WALK_GRACE_BUILDS: u32 = 8;

impl layout_ctx::LayoutCtx {
    pub(crate) fn build_layout_from_document(
        &self,
        document: &Document,
        external_stylesheets: &[Stylesheet],
        javascript_enabled: bool,
    ) -> LayoutBox {
        // Read by `with_building` once this build is over.
        relayout_cause::set_last_build_reused_tree(false);
        relayout_cause::set_last_build_partial(RESTYLE_BUILD.with(|build| build.borrow().is_some()));
        // A full build replaces the view's styles of boxless elements
        // (`display: contents`, the root). A restyle keeps the ones it does
        // not walk.
        if RESTYLE_BUILD.with(|build| build.borrow().is_none()) {
            self.with_building_lay(|lay| {
                lay.boxless_styles.borrow_mut().clear();
                lay.pseudo_styles.borrow_mut().clear();
                // Re-marked at each svg the build reaches; one that left the document drops out.
                lay.svg_inline_display.borrow_mut().clear();
            });
        }
        // YAHOO-Y1: hidden subtrees and `<head>` are styled only for a page
        // that reads them: script asked for one no build styled, or read
        // one since the last build. RO-TICK-FORCED-LAYOUT: a page that read
        // them keeps the walk for `HIDDEN_WALK_GRACE_BUILDS` builds with no
        // read, so a reader that skips a turn (a ResizeObserver tick holding
        // for a frame) does not force a full build on its next read.
        self.with_building_lay(|lay| {
            let wanted = lay.hidden_styles.wanted.replace(false);
            let read = lay.hidden_style_reads.replace(0) > 0;
            let walk = if wanted || read {
                lay.hidden_quiet_builds.set(0);
                true
            } else if lay.hidden_styles.walked.get() && lay.hidden_quiet_builds.get() < HIDDEN_WALK_GRACE_BUILDS {
                lay.hidden_quiet_builds.set(lay.hidden_quiet_builds.get() + 1);
                true
            } else {
                false
            };
            lay.hidden_styles.walked.set(walk);
            // SVG-CHILD-COMPUTED-STYLE: the svgs whose content this build styles, by the same rule.
            let asked: Vec<usize> = lay.hidden_styles.svg_wanted.borrow_mut().drain(..).collect();
            let svg_read = lay.svg_style_reads.replace(0) > 0;
            if !asked.is_empty() || svg_read {
                lay.svg_quiet_builds.set(0);
            } else if !lay.svg_walked.borrow().is_empty() {
                lay.svg_quiet_builds.set(lay.svg_quiet_builds.get() + 1);
                if lay.svg_quiet_builds.get() > HIDDEN_WALK_GRACE_BUILDS {
                    lay.svg_walked.borrow_mut().clear();
                }
            }
            lay.svg_walked.borrow_mut().extend(asked);
            // A restyle that does not walk keeps the hidden notes outside
            // what it restyles (rebuilding them would walk the whole page
            // per write); `held` tells `under_hidden` they exist (#1670 R1).
            let held = lay.boxless_styles.borrow().values().any(|n| n.hidden);
            lay.hidden_styles.held.set(held);
        });
        let parse_started = cascade_timing_enabled().then(std::time::Instant::now);

        // `@media` rules apply only where their queries match this view's
        // viewport. Without a view (ad-hoc builds) there is no viewport to
        // ask, so conditional rules stay out rather than guessing a size.
        let viewport = self.building_viewport();
        let memo_key = StyleMemoKey {
            view: self.building_id(),
            document: document as *const Document,
            external_sheets: external_stylesheets.len(),
            viewport,
            focus: self.building_focus(),
            page_focus: self
                .building_lay()
                .and_then(|lay| lay.focus_chain.borrow().first().map(|raw| (*raw, lay.focus_visible.get()))),
            hover: self.building_lay().and_then(|lay| lay.hover_chain.borrow().first().copied()),
            active: self.building_lay().and_then(|lay| lay.active_chain.borrow().first().copied()),
            fonts: self.web_font_count(),
            // CQ-UNITS: a build that runs the walk for `cq*` units seen in an
            // inline style is another cascade than the one before it.
            containers: self
                .with_building_lay(|lay| {
                    containers_fingerprint(&lay.container_sizes.borrow()) ^ u64::from(lay.cq_units_seen.get())
                })
                .unwrap_or(0),
        };

        // Unless RUSTKIT_TREE_REUSE=0: the images relayout takes the box tree
        // the sheets relayout built instead of walking the DOM again. Not
        // while a transition runs: its frames come from the walk.
        let traced = self.style_trace.borrow().is_some()
            || RESTYLE_BUILD.with(|build| build.borrow().is_some());
        if !traced && !self.building_view_has_edits() && !self.building_view_animates() {
            if let Some(tree) = self.reused_tree(&memo_key) {
                relayout_cause::set_last_build_reused_tree(true);
                if let Some(started) = parse_started {
                    let ms = started.elapsed().as_secs_f64() * 1000.0;
                    info!(
                        parse_ms = 0.0,
                        cascade_ms = ms,
                        sheets_ms = 0.0,
                        vars_ms = 0.0,
                        index_ms = 0.0,
                        walk_ms = ms,
                        "Cascade timing"
                    );
                }
                return tree;
            }
        }

        // Extract stylesheets from <style> elements: parsed, or taken from
        // the view's sheet cache when their text is one it has seen.
        let extract_started = std::time::Instant::now();
        let inline_owned = self.inline_sheets(document, self.building_lay().as_deref(), javascript_enabled);
        let inline_sheets: Vec<Rc<Stylesheet>> = inline_owned.iter().map(|(_, sheet)| sheet.clone()).collect();
        // Where each `<style>` and `<link>` sheet goes: document order
        // across both kinds (#984 second HOLD).
        let order = sheet_document_order(
            document,
            &inline_owned,
            external_stylesheets.len(),
            &self.building_external_sheet_owners(),
            javascript_enabled,
        );
        let mut parsed = match sheet_cache_enabled() {
            true => self.take_sheets_parsed(),
            false => inline_sheets.len(),
        };
        // `document.adoptedStyleSheets` follows the document's `<style>`
        // and `<link>` sheets. The document node holds the text.
        let mut adopted: Vec<String> =
            document.root().adopted_styles().into_iter().filter(|text| !text.is_empty()).collect();
        // `CSS.registerProperty()` registrations, as `@property` text after
        // every sheet (TRANS-F).
        let registered = document.registered_property_rules();
        if !registered.is_empty() {
            adopted.push(registered);
        }
        // What the prepared sheets are made of, by identity (see
        // `SheetsFingerprint`); `None` when the build cannot vouch for it.
        let fingerprint = self.sheets_fingerprint(&inline_sheets, external_stylesheets, &adopted, viewport, &order);

        // Everything from here to the finished box tree is what Chrome's
        // `UpdateLayoutTree` covers; stylesheet parsing above is its `parse`.
        let cascade_started = parse_started.map(|t| (t.elapsed(), std::time::Instant::now()));
        // Sub-phase marks for the "Cascade timing" line: sheet copy and
        // `@media` filter, custom-property extraction, rule index, walk.
        let mark = || cascade_started.map(|_| std::time::Instant::now());

        // LAT4: the view's last prepared sheets, while nothing they were
        // made from changed. A `<style>` whose text changed is a new sheet
        // from the sheet cache (only it parsed), a late or replaced
        // `<link>` list a new `Rc`, an adopted sheet's edit new text, a
        // resize another viewport: each a different fingerprint.
        let lay = self.building_lay();
        let prepared = match (&fingerprint, &lay) {
            (Some(now), Some(lay)) => lay
                .prepared_sheets
                .borrow()
                .as_ref()
                .filter(|prepared| prepared.from.as_ref().is_some_and(|from| from.same_as(now)))
                .cloned(),
            _ => None,
        };
        let prepared_reused = prepared.is_some();
        let (vars_started, prepared) = match prepared {
            Some(prepared) => (mark(), prepared),
            None => {
                // Copies: the steps below filter and rank the rules in
                // place, and must not reach the cached sheets.
                // `<style>` and `<link>` sheets at their document positions.
                let mut stylesheets: Vec<Stylesheet> = order
                    .iter()
                    .map(|(slot, media)| match slot {
                        SheetRef::Inline(i) => Stylesheet::clone(&inline_sheets[*i]),
                        SheetRef::External(i) => sheet_under_media(&external_stylesheets[*i], media),
                    })
                    .collect();
                for text in &adopted {
                    parsed += 1;
                    match Stylesheet::parse(text) {
                        Ok(stylesheet) => stylesheets.push(stylesheet),
                        Err(e) => warn!(?e, "Failed to parse an adopted stylesheet"),
                    }
                }
                Engine::keep_rules_for_viewport(&mut stylesheets, viewport);
                // CSS Cascade 5 §6.4: rank each rule's `@layer` in document order.
                rustkit_css::assign_layer_order(&mut stylesheets);
                let vars_started = mark();
                let css_vars = Rc::new(self.extract_css_variables(&stylesheets));
                // The `::first-letter` scan runs only on a page with some
                // `@container` rule (#782 R2 nit).
                let any_container_rule =
                    stylesheets.iter().any(|s| s.rules.iter().any(|r| !r.container.is_empty()));
                // CQ-UNITS: a container query length unit anywhere in the
                // sheets needs the walk as much as an `@container` rule.
                let any_cq_unit = stylesheets.iter().any(|s| {
                    s.rules.iter().any(|r| {
                        r.declarations.iter().any(|d| match &d.value {
                            rustkit_css::PropertyValue::Specified(v) => rustkit_css::value_has_cq_unit(v),
                            _ => false,
                        })
                    })
                });
                // CNN-REPLAY-30S: the attributes `attr()` in a value reads (no selector names them).
                let mut attr_reads = Some(Vec::new());
                for s in stylesheets.iter() {
                    let rules = s.rules.iter().flat_map(|r| &r.declarations).filter_map(|d| match &d.value {
                        rustkit_css::PropertyValue::Specified(v) => Some(v.as_str()),
                        _ => None,
                    });
                    let frames = s.keyframes.iter().flat_map(|k| &k.frames).flat_map(|f| &f.declarations).map(|d| d.value.as_str());
                    for value in rules.chain(frames) {
                        note_attr_function_reads(value, &mut attr_reads);
                    }
                }
                let attr_reads = Rc::new(attr_reads);
                let container_first_letter = any_container_rule
                    && stylesheets
                        .iter()
                        .any(|s| s.rules.iter().any(container_query::floats_first_letter));
                let registry = registered_props::registry_for(&stylesheets);
                let prepared = PreparedSheets {
                    from: fingerprint.clone(),
                    // The document tree's sheets. Shared, so the build can
                    // hand them back to nodes slotted from the document
                    // (`shadow_tree`); the rules stay where they are, so
                    // the rule index still recognizes them.
                    sheets: Rc::new(stylesheets),
                    registry,
                    css_vars,
                    any_container_rule,
                    any_cq_unit,
                    attr_reads,
                    container_first_letter,
                };
                if let (Some(_), Some(lay)) = (&prepared.from, &lay) {
                    *lay.prepared_sheets.borrow_mut() = Some(prepared.clone());
                }
                (vars_started, prepared)
            }
        };
        drop(lay);
        drop(inline_sheets);
        let stylesheets = prepared.sheets;
        let css_vars = prepared.css_vars;
        let _registry = registered_props::RegistryScope::install(prepared.registry.clone());
        let _tree_indexes = TreeRuleIndexScope::install();
        let _tree_scopes = shadow_tree::BuildScope::install(
            document,
            &stylesheets,
            viewport,
            javascript_enabled,
            self.building_lay().map(|lay| lay.tree_styles.clone()),
        );
        let index_started = mark();
        // CQ1: the view's last layout's container sizes answer the queries;
        // `lay_out_document` lays out again while they move.
        let cq_units_seen = self.with_building_lay(|lay| lay.cq_units_seen.get()).unwrap_or(false);
        let walk = prepared.any_container_rule || prepared.any_cq_unit || cq_units_seen;
        let measured_containers = self
            .with_building_lay(|lay| {
                lay.container_rules.set(walk);
                *lay.attr_reads.borrow_mut() = prepared.attr_reads.clone();
                lay.container_sizes.borrow().clone()
            })
            .unwrap_or_default();
        let _container_queries = container_query::DocumentScope::install(
            viewport,
            walk,
            prepared.container_first_letter,
            measured_containers,
        );

        // A replayed style records no trace entries, so a traced build
        // always cascades in full.
        let style_memo = (!traced)
            .then(|| StyleMemoBuild::begin(memo_key))
            .flatten();
        // A replaying build asks `@container` conditions only where the
        // memo misses: its record merges into the recording build's.
        container_query::note_replaying(style_memo.as_ref().is_some_and(StyleMemoBuild::replays));

        // Every element's cascade below consults this; it is dropped (and
        // uninstalled) when the build returns. A replaying build takes its
        // styles from the memo and skips building it; a node the recording
        // missed still cascades correctly, by the unindexed scan.
        let retained_replay = STYLE_MEMO.with(|m| m.borrow().as_ref().is_some_and(|memo| memo.retained));
        let mut form_state_used = false;
        let _rule_index = match style_memo.as_ref().is_some_and(StyleMemoBuild::replays) && !retained_replay {
            true => None,
            false => {
                let index = self.shared_rule_index(&stylesheets, fingerprint);
                // `:indeterminate` / `:default` marks are computed only for a document whose sheets name them.
                let pseudos = &index.reads.invalidation.pseudos;
                form_state_used = pseudos.contains_key("indeterminate") || pseudos.contains_key("default");
                if let Some(lay) = self.building_lay() {
                    *lay.rule_reads.borrow_mut() = Some(index.clone());
                }
                Some(RuleIndexScope::install_for(RuleIndex::source_of(&stylesheets), index))
            }
        };

        // Always on. A shared style records no trace entries, so a traced build never shares.
        let _style_share = StyleShareScope::install(match traced {
            true => StyleShareMode::Off,
            false => style_share_mode(),
        });
        // `:has()` answers for this build's DOM.
        let _has_memo = HasMemoScope::install();
        let _form_state = FormStateScope::enter(form_state_used);

        let walk_started = mark();

        // A trace describes ONE build. Keeping entries from the previous
        // page would let `hiwave_style` answer with a stale element that no
        // longer exists — the same class of lie as a gate reading a stale
        // snapshot.
        if let Some(trace) = self.style_trace.borrow_mut().as_mut() {
            trace.clear();
        }

        let reused = stylesheets.len().saturating_sub(parsed);
        let extract_ms = extract_started.elapsed().as_secs_f64() * 1000.0;
        SheetExtract::add(SheetExtract {
            builds: 1,
            parsed,
            reused,
            prepared_built: usize::from(!prepared_reused),
            prepared_reused: usize::from(prepared_reused),
            extract_us: (extract_ms * 1000.0) as u64,
        });
        info!(
            inline_count = inline_owned.len(),
            external_count = order.len() - inline_owned.len(),
            css_var_count = css_vars.len(),
            reused,
            parsed,
            prepared = if prepared_reused { "reused" } else { "built" },
            extract_ms = format_args!("{extract_ms:.1}"),
            "Extracted stylesheets and CSS variables"
        );

        // Create root layout box for the document
        let mut root_style = ComputedStyle::new();
        root_style.background_color = rustkit_css::Color::WHITE;
        let mut root_box = LayoutBox::new(BoxType::Block, root_style);

        // Compute the <html> element's style so its inherited properties (line-height,
        // font-family, color, font-size, ...) propagate into <body> and below. Layout starts
        // at <body>, but parity-reset.css — and browsers' own UA sheet — set inherited
        // properties on <html>; building body with `parent_style = None` silently dropped them
        // (e.g. `html { line-height: 1.5 }` never reached any heading). Chrome inherits html's
        // computed values through body to every descendant.
        let html_style = document.document_element().and_then(|html| {
            if let NodeType::Element {
                tag_name,
                attributes,
                ..
            } = &html.node_type
            {
                let _relational = RelationalNodeScope::enter(Some(html.clone()));
                Some(memoized_style(html.id, || {
                    let mut style = self.compute_style_for_element(
                        tag_name,
                        attributes,
                        &stylesheets,
                        // The document element has no inherited author declarations.
                        // Its own matched root rules still enter the ordinary cascade.
                        &HashMap::new(),
                        &[],
                        &[],
                        SiblingContext::SOLE.with_children(true),
                        None,
                    );
                    // CSS Display 3 §2.7: the root element is always
                    // blockified, and `display: contents` on it computes
                    // to `block` (the root always generates a principal box).
                    // Layout starts at body, so this is the style script
                    // reads for `<html>` and the parent style body inherits.
                    if style.display == rustkit_css::Display::Contents {
                        style.display = rustkit_css::Display::Block;
                    }
                    style.display = style.display.blockified();
                    style
                }))
            } else {
                None
            }
        });
        // ROOT-REM: `<html>`'s font-size is absolute from here (against the initial value), and
        // it is what `rem` is for everything below it and for this view's layout.
        let html_style = html_style.map(|mut style| {
            let px = absolutize_root_font_size(&mut style, self.building_viewport());
            rustkit_css::set_root_font_px(px);
            let before = self.with_building_lay(|lay| lay.root_font_px.replace(Some(px))).flatten();
            if before.is_some_and(|b| b != px) {
                forget_styles_for_root_font();
            }
            style
        });
        if html_style.is_none() {
            rustkit_css::set_root_font_px(16.0);
            self.with_building_lay(|lay| lay.root_font_px.set(Some(16.0)));
        }
        // `<html>` has no layout box (the walk starts at body). Publish its
        // computed style anyway, or `getComputedStyle(documentElement)`
        // reads `display: none` from the "no box" path.
        if let (Some(html), Some(style)) = (document.document_element(), html_style.as_ref()) {
            let mut root = LayoutBox::new(BoxType::Block, style.clone());
            root.node_id = Some(html.id.raw());
            self.note_boxless_style(&root, None);
        }

        // CH2.E7: the viewport's scrollbar is styled by the root element's
        // `scrollbar-*` properties and `::-webkit-scrollbar*` parts; the
        // root box carries them. `overflow: hidden | clip` on `<html>`
        // shows no bar.
        if let (Some(html), Some(style)) = (document.document_element(), html_style.as_ref()) {
            if let NodeType::Element { attributes, .. } = &html.node_type {
                let hides = matches!(
                    style.overflow_y,
                    rustkit_css::Overflow::Hidden | rustkit_css::Overflow::Clip
                );
                root_box.style.scrollbar_width = if hides {
                    rustkit_css::ScrollbarWidth::None
                } else {
                    style.scrollbar_width
                };
                root_box.style.scrollbar_color = style.scrollbar_color;
                root_box.style.webkit_scrollbar = self.webkit_scrollbar_style(
                    "html",
                    attributes,
                    &stylesheets,
                    &[],
                    &[],
                    SiblingContext::SOLE.with_children(true),
                    style,
                );
            }
        }

        // `<html>` has no box here, but its width and `container-type` count.
        let html_node = document.document_element().map(|html| html.id.raw());
        let _html_container_scope = html_style
            .as_deref()
            .map(|s| container_query::ElementScope::enter(s, None, Some("html"), html_node));

        if let Some(lay) = self.building_lay() {
            lay.html_clips.set(html_style.as_ref().is_some_and(|s| {
                s.overflow_x != rustkit_css::Overflow::Visible
                    || s.overflow_y != rustkit_css::Overflow::Visible
            }));
        }

        // Get the body element and build layout from it
        if let Some(body) = document.body() {
            debug!("Found body element, building layout with stylesheets");
            // Identity tracking starts at body, matching Chrome's capture: it
            // skips `html`, so `body` is the root of every selector path.
            let element_ids = Cell::new(0);
            // The root element has no box, but it is body's parent in every
            // selector: `.client-js .x`, `html.dark .x`, `html > body`.
            let root_ancestor: Vec<Ancestor> = document
                .document_element()
                .and_then(|html| match &html.node_type {
                    NodeType::Element { tag_name, attributes, .. } => Some(Rc::new((
                        lower_tag(tag_name).to_string(),
                        element_classes(attributes),
                        attributes.get("id").cloned(),
                        Some(Rc::new(attributes.clone())),
                    ))),
                    _ => None,
                })
                .into_iter()
                .collect();
            let styles = root_restyle::Walk::begin(
                self, &stylesheets, !traced && !walk && style_memo.is_none() && _rule_index.is_some(),
            );
            let body_box = self.build_layout_from_parent_style_and_path(
                &body,
                &stylesheets,
                &css_vars,
                &root_ancestor,
                html_style.as_deref(),
                &[],
                SiblingContext::SOLE.with_children(Engine::node_has_children(&body)),
                "body",
                &element_ids,
                false,
            );
            drop(styles);
            self.with_building_lay(|lay| lay.last_build_elements.set(element_ids.get() as u32));
            // `<head>` generates no box and the walk starts at body, but
            // script appends elements to it and reads their style (yahoo's
            // ad-block bait, YAHOO-Y1): style it and what is under it.
            if let (Some(head), Some(html_style)) = (document.head(), html_style.as_deref()) {
                self.note_head_styles(&head, &stylesheets, &css_vars, &root_ancestor, html_style);
            }
            // CSS 2.1 §14.2: the CANVAS background comes from the html
            // element, or from body when html's is transparent. The root box
            // paints it across the whole viewport (see the post-layout
            // viewport fill). Without this, a short page painted the body's
            // background only over its content height and left the rest of
            // the viewport white — invisible on the 26 campaign pages (all
            // viewport-filling), 52% of the frame on holdout-flex-toolbar.
            let html_bg = html_style
                .as_ref()
                .map(|s| s.background_color)
                .unwrap_or(rustkit_css::Color::TRANSPARENT);
            let mut body_box = body_box;
            if html_bg.a > 0.0 {
                root_box.style.background_color = html_bg;
            } else {
                // Port-back of Athena's #18 refinement: TRANSFER the
                // background (color + gradient) to the canvas and clear it
                // from body, so it paints once with true propagation
                // semantics — the paint-twice-same-color shortcut broke on
                // gradients and translucent colors.
                //
                // background_layers MUST move too. The shorthand parser
                // dual-stores a gradient in BOTH background_gradient (legacy)
                // and background_layers (multi-layer) — see the `background`
                // handler. Clearing only the legacy field left body's
                // background_layers intact, so the canvas painted the legacy
                // copy AND body re-painted the layer copy: a translucent
                // gradient layer (about's `…, transparent 50%` hero glow)
                // composited TWICE, over-saturating to effective alpha
                // 1-(1-a)² (0.15 → 0.277). Opaque backgrounds hid it
                // (double-compositing an opaque color is idempotent).
                root_box.style.background_color = body_box.style.background_color;
                root_box.style.background_gradient = body_box.style.background_gradient.clone();
                root_box.style.background_layers = body_box.style.background_layers.clone();
                if root_box.style.background_color.a > 0.0
                    || root_box.style.background_gradient.is_some()
                    || !root_box.style.background_layers.is_empty()
                {
                    body_box.style.background_color = rustkit_css::Color::TRANSPARENT;
                    body_box.style.background_gradient = None;
                    body_box.style.background_layers.clear();
                }
            }
            root_box.children.push(body_box);
            // Percentage heights on body resolve against html's height
            // (CSS 2.1 §10.5), which the anonymous root stands in for.
            root_box.root_element_height = Some(
                html_style
                    .as_ref()
                    .map(|s| s.height.clone())
                    .unwrap_or(rustkit_css::Length::Auto),
            );
        } else if let Some(html) = document.document_element() {
            // Fallback: use html element if no body
            debug!("No body found, using html element");
            let html_box =
                self.build_layout_from_node_with_styles(&html, &stylesheets, &css_vars, &[]);
            root_box.children.push(html_box);
        } else {
            warn!("No body or html element found!");
        }

        info!(total_children = root_box.children.len(), "Root box built");
        // LAT22 probe: the shadow trees' sheets in this build.
        let shadow = shadow_tree::take_build_stats();
        if shadow.roots > 0 {
            info!(
                roots = shadow.roots,
                sheets_parsed = shadow.parsed,
                ms = %format!("{:.1}", shadow.ms),
                "Shadow tree styles"
            );
        }
        self.with_building_lay(|lay| {
            lay.last_shadow_build.set(shadow);
            lay.last_unindexed_cascades.set(UNINDEXED_CASCADES.with(Cell::get));
        });
        if let (Some((parse, started)), Some(vars), Some(index), Some(walk)) =
            (cascade_started, vars_started, index_started, walk_started)
        {
            let cascade = started.elapsed();
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
            info!(
                parse_ms = ms(parse),
                cascade_ms = ms(cascade),
                sheets_ms = ms(vars - started),
                vars_ms = ms(index - vars),
                index_ms = ms(walk - index),
                walk_ms = ms(walk.elapsed()),
                "Cascade timing"
            );
        }
        if let Some(build) = &style_memo {
            self.snapshot_tree(build, &root_box);
        }
        root_box
    }
}


impl layout_ctx::LayoutCtx {
    /// True when the view being built holds typed text: a form control's
    /// box carries it, and the style memo's key does not cover it.
    pub(crate) fn building_view_has_edits(&self) -> bool {
        self.with_building_lay(|lay| !lay.edit_states.borrow().is_empty()).unwrap_or(false)
    }

    /// A transition is running in the view being built. Its overlaid
    /// value is one frame's: a tree kept now would replay that frame, and
    /// a kept tree taken now would skip the frame due.
    pub(crate) fn building_view_animates(&self) -> bool {
        // A2.2: so is an svg paint transition (the svg's raster key moves).
        self.with_building_lay(|lay| {
            let anims = lay.animations.borrow();
            anims.running() || anims.svg_moving()
        })
        .unwrap_or(false)
    }
}


impl layout_ctx::LayoutCtx {
    /// The box tree an earlier build with this key left in the memo, with
    /// every `<img>` box's natural size resolved again: images are what
    /// loads between the two builds.
    pub(crate) fn reused_tree(&self, key: &StyleMemoKey) -> Option<LayoutBox> {
        let (mut tree, images) = STYLE_MEMO.with(|m| {
            let mut slot = m.borrow_mut();
            let memo = slot.as_mut()?;
            if memo.tree_reuse != TreeReuse::Reuse || memo.key.as_ref() != Some(key) {
                return None;
            }
            Some((memo.tree.take()?, std::mem::take(&mut memo.tree_images)))
        })?;
        let boxes = self.refresh_image_sizes(&mut tree, &images);
        info!(boxes, images = images.len(), "Tree reuse");
        Some(tree)
    }
}


impl layout_ctx::LayoutCtx {
    /// Leave a recording build's tree for the next build with its key, or
    /// (RUSTKIT_TREE_REUSE=verify) compare it with the tree a replaying
    /// build has just walked.
    pub(crate) fn snapshot_tree(&self, build: &StyleMemoBuild, root_box: &LayoutBox) {
        let mode = STYLE_MEMO.with(|m| m.borrow().as_ref().map(|memo| memo.tree_reuse));
        if matches!(mode, None | Some(TreeReuse::Off))
            || self.building_view_has_edits()
            || self.building_view_animates()
        {
            return;
        }
        if build.use_ == MemoUse::Record {
            STYLE_MEMO.with(|m| {
                if let Some(memo) = m.borrow_mut().as_mut() {
                    if !memo.tree_unusable {
                        memo.tree = Some(root_box.clone());
                    }
                }
            });
        } else if mode == Some(TreeReuse::Verify) {
            let taken = STYLE_MEMO.with(|m| {
                let mut slot = m.borrow_mut();
                let memo = slot.as_mut()?;
                Some((memo.tree.take()?, std::mem::take(&mut memo.tree_images)))
            });
            let Some((mut tree, images)) = taken else {
                return;
            };
            let boxes = self.refresh_image_sizes(&mut tree, &images);
            let mut mismatches = 0usize;
            count_tree_differences(&tree, root_box, &mut mismatches);
            match mismatches {
                0 => info!(boxes, mismatches, "Tree reuse verify"),
                _ => warn!(boxes, mismatches, "Tree reuse verify"),
            }
            STYLE_MEMO.with(|m| {
                if let Some(memo) = m.borrow_mut().as_mut() {
                    memo.tree_mismatches = mismatches;
                }
            });
        }
    }
}


impl layout_ctx::LayoutCtx {
    /// Resolve the natural size of every `<img>` box in a reused tree again,
    /// as the walk would now. Returns the number of boxes in the tree.
    pub(crate) fn refresh_image_sizes(
        &self,
        layout_box: &mut LayoutBox,
        images: &HashMap<usize, (Option<f32>, Option<f32>)>,
    ) -> usize {
        // An inline `<svg>` box carries an identity but no recorded size
        // hints — only `<img>` boxes call `note_snapshot_image` — so the
        // lookup misses and there is nothing to refresh: an svg's size comes
        // from the DOM subtree, which has not changed.
        let hints = layout_box
            .identity
            .as_ref()
            .and_then(|identity| images.get(&identity.element_id));
        if let (
            BoxType::Image {
                url,
                natural_width,
                natural_height,
            },
            Some((w, h)),
        ) = (&mut layout_box.box_type, hints)
        {
            // The box may paint an `<img>`'s previous image while its new
            // `src` loads (LAT9): once the new one is in, it paints that. The density is that of
            // the image actually painted (E54b): the old image is not divided by the new pick's.
            let mut density = 1.0_f32;
            if let Some(node) = layout_box.node_id {
                let wanted = self
                    .with_building_lay(|lay| lay.shown_images.borrow().get(&node).map(|e| e.wanted.clone()))
                    .flatten();
                if let Some(wanted) = wanted {
                    let wanted_density = self
                        .with_building_lay(|lay| lay.shown_images.borrow().get(&node).map(|e| e.wanted_density))
                        .flatten()
                        .unwrap_or(1.0);
                    if let Some((paint, painted_density)) =
                        self.with_building_lay(|lay| self.img_src_to_paint(lay, node, &wanted, wanted_density))
                    {
                        *url = paint;
                        density = painted_density;
                    }
                }
            }
            (*natural_width, *natural_height) = self.img_natural_size(url, *w, *h, density);
        }
        1 + layout_box
            .children
            .iter_mut()
            .map(|child| self.refresh_image_sizes(child, images))
            .sum::<usize>()
    }

    /// The URL an `<img>` paints (LAT9): its `src` once that image is
    /// loaded; until then, after a `src` swap, the image it last painted, as
    /// Chrome keeps the current image up while the new request is pending.
    /// Once the new image's load has settled as failed
    /// ([`layout_ctx::FailedImages`]) the old one goes and the box paints
    /// `src`, the broken image a failed first load gives (LAT9-r1, as
    /// Chrome). An empty `src` takes nothing over. Records `src` as the
    /// element's wanted URL, which a reused tree resolves again
    /// ([`Self::refresh_image_sizes`]).
    pub(crate) fn img_src_to_paint(
        &self,
        lay: &layout_ctx::ViewLayout,
        node: usize,
        src: &str,
        density: f32,
    ) -> (String, f32) {
        let ready = |url: &str| {
            Url::parse(url).is_ok_and(|u| {
                u.scheme() == "data" || self.image_manager.is_cached(&u) || self.svg_cache.borrow().contains_key(u.as_str())
            })
        };
        let mut images = lay.shown_images.borrow_mut();
        let entry = images.entry(node).or_default();
        if entry.wanted != src {
            entry.wanted = src.to_string();
        }
        entry.wanted_density = density;
        if ready(src) {
            if entry.shown.as_deref() != Some(src) {
                entry.shown = Some(src.to_string());
            }
            entry.shown_density = density;
            return (src.to_string(), density);
        }
        if lay.failed_images.borrow().urls.contains(src) {
            entry.shown = None;
            return (src.to_string(), density);
        }
        match &entry.shown {
            Some(shown) if !src.is_empty() && shown != src && ready(shown) => (shown.clone(), entry.shown_density),
            _ => (src.to_string(), density),
        }
    }

    /// An `<img>`'s natural size, from what is loaded at layout time.
    /// `src` is absolute; the hints are its `width=`/`height=` attributes.
    pub(crate) fn img_natural_size(
        &self,
        src: &str,
        explicit_width: Option<f32>,
        explicit_height: Option<f32>,
        density: f32,
    ) -> (f32, f32) {
        let loaded = Url::parse(src).ok().and_then(|parsed_url| {
            if let Some(cached) = self.image_manager.get_cached(&parsed_url) {
                Some(cached)
            } else if parsed_url.scheme() == "data" {
                self.image_manager.load_blocking(parsed_url).ok()
            } else {
                None
            }
        });

        // Vector images: the SVG's own sizing (viewBox/width/height)
        // is the natural size the raster cache can't provide.
        let svg_size = Url::parse(src).ok().and_then(|u| {
            self.svg_cache.borrow().get(u.as_str()).map(|svg| {
                svg.get_size(
                    explicit_width.unwrap_or(300.0),
                    explicit_height.unwrap_or(150.0),
                )
            })
        });

        match (&loaded, svg_size) {
            // A decoded raster is `density` image pixels per CSS pixel (a 2x pick of a 200 px image
            // is 100 CSS px wide, as Chrome's naturalWidth says).
            (Some(image), _) => {
                let d = if density.is_finite() && density > 0.0 { density } else { 1.0 };
                (image.natural_width as f32 / d, image.natural_height as f32 / d)
            }
            (None, Some((w, h))) => (w, h),
            // Image unavailable at layout time: fall back to the
            // width=/height= attributes, then the placeholder size.
            (None, None) => match (explicit_width, explicit_height) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, w), // Assume square if only width
                (None, Some(h)) => (h, h), // Assume square if only height
                (None, None) => (150.0, 150.0), // Default placeholder size
            },
        }
    }
}

impl Engine {

    /// Build a layout box from a DOM node with stylesheet support.
    /// Build the Chrome-compatible selector SEGMENT for one element, e.g.
    /// `div.hero:nth-of-type(1)`.
    ///
    /// This mirrors `getSelector()` in `tools/parity_oracle/capture_baseline.mjs`
    /// as it stood when `baselines/chrome-148/**/layout-rects.json` was
    /// captured. It is a JOIN KEY, not a display string: it must reproduce
    /// Chrome's output byte-for-byte or the geometry oracle silently fails to
    /// pair boxes — and a silent failure to pair reads as "no geometry error",
    /// which is the exact class of lying instrument this campaign exists to end.
    ///
    /// Two quirks of the capture script are reproduced DELIBERATELY, not fixed:
    ///
    /// 1. A multi-class element yields `div.card featured`: the raw `className`
    ///    is concatenated after a single dot, so the internal space survives.
    ///    The result is not a valid CSS selector — it is the key committed in
    ///    the baselines, and 572 baseline selectors depend on it.
    /// 2. `:nth-of-type(N)` is appended ONLY when the element has more than one
    ///    same-tag element sibling, so a unique child carries no index.
    ///
    /// Class whitespace is normalized (runs collapsed, ends trimmed) to match
    /// `el.className` for well-formed markup; all 886 class attributes in the
    /// corpus are already normal, so this is a robustness measure and not a
    /// behavioral difference on any current case.
    pub(crate) fn selector_segment(
        tag_lower: &str,
        attributes: &rustkit_dom::AttrMap,
        same_tag_index: usize,
        same_tag_total: usize,
        is_foreign: bool,
    ) -> String {
        let mut segment = String::from(tag_lower);

        // Chrome's capture guards on `typeof el.className === 'string'`. For an
        // SVG or MathML element `className` is an SVGAnimatedString object, so
        // the guard fails and the class is DROPPED: a classed `<svg>` is keyed
        // as plain `svg`. Reproducing that is not optional — shelf.html has a
        // classed inline svg, and getting this wrong lost the svg and both of
        // its children from the join.
        if let Some(class_attr) = attributes.get("class").filter(|_| !is_foreign) {
            let classes = class_attr.split_whitespace().collect::<Vec<_>>().join(" ");
            if !classes.is_empty() {
                segment.push('.');
                segment.push_str(&classes);
            }
        }

        if same_tag_total > 1 {
            segment.push_str(":nth-of-type(");
            segment.push_str(&same_tag_index.to_string());
            segment.push(')');
        }

        segment
    }

    /// Whether a parent's build keeps `child` (already reboxed if a culled inline) among its boxes:
    /// blocks with children, visible styling or a part in layout while empty; inlines with content
    /// or visible styling; text, images, form controls and line breaks always. A full build and a
    /// restyle build's roots both ask this (BOXES-DIFF), so a splice keeps what a full build keeps.
    pub(crate) fn parent_keeps(child: &LayoutBox, parent_style: &ComputedStyle) -> bool {
        match child.box_type {
            // An element's block keeps its box even when empty, as in Chrome: it breaks
            // the line between inline content (`aaa<div></div>bbb` is two lines) and has
            // a rect scripts and the geometry oracle read. Its margins still collapse
            // through it. The boxes left to drop are anonymous ones and the stand-ins
            // that carry no element: `display: none`, and head/script/style content.
            BoxType::Block
                if child.node_id.is_some() && child.style.display != rustkit_css::Display::None =>
            {
                true
            }
            BoxType::Block | BoxType::AnonymousBlock => {
                !child.children.is_empty()
                    || Engine::has_visible_styling(&child.style)
                    || Engine::empty_block_affects_layout(child, parent_style)
            }
            BoxType::Inline => {
                Engine::has_content_children(child) || Engine::has_visible_styling(&child.style)
            }
            BoxType::Text(_)
            | BoxType::Image { .. }
            | BoxType::FormControl(_)
            | BoxType::LineBreak => true,
        }
    }

    /// Attach element identity so the geometry oracle can join this box to
    /// Chrome's selector-keyed rects.
    ///
    /// One implementation for every box built from an element, because the
    /// branches that build REPLACED and FORM-CONTROL boxes return before the
    /// generic path and so carried no identity at all: every `<img>` and every
    /// `<input>`/`<select>`/`<textarea>`/leaf `<button>` in the corpus reached
    /// Gate A as a `missing_box` join failure and was never compared (measured
    /// 2026-08-22 — all 14 of images-intrinsic's join failures are its images).
    ///
    /// Anonymous, text and pseudo-element boxes are built elsewhere and
    /// correctly keep `identity: None`; the `Option` is what stops the oracle
    /// pairing them positionally with real Chrome elements.
    pub(crate) fn attach_identity(
        layout_box: &mut LayoutBox,
        selector_path: &str,
        attributes: &rustkit_dom::AttrMap,
        tag_lower: &str,
        element_ids: &Cell<usize>,
    ) {
        if selector_path.is_empty() {
            return;
        }
        let reported = Self::reported_selector(selector_path, attributes);
        let next_id = element_ids.get() + 1;
        element_ids.set(next_id);
        layout_box.set_identity(ElementIdentity {
            element_id: next_id,
            tag: tag_lower.to_string(),
            selector: reported,
        });
    }

    /// The selector Chrome REPORTS for an element, given its structural path.
    ///
    /// Chrome's `getSelector()` short-circuits to `#id` before walking the tree,
    /// and stops the walk at `body`, so the body element reports `html > body`
    /// (`html > body.<class>` when body is classed: its own segment is built
    /// before the walk reaches `html`).
    /// Neither affects descendant paths — a child of an id'd element still
    /// reports the full tag/class path — which is why the reported selector and
    /// the path used to build children are computed separately.
    pub(crate) fn reported_selector(selector_path: &str, attributes: &rustkit_dom::AttrMap) -> String {
        match attributes.get("id") {
            Some(id) if !id.is_empty() => format!("#{}", id),
            // Body's own segment carries its class (`html > body.focus-mode`);
            // only its descendants hang off a bare `body`.
            _ if selector_path == "body" => {
                format!("html > {}", Self::selector_segment("body", attributes, 1, 1, false))
            }
            _ => selector_path.to_string(),
        }
    }

    /// Whether this tag opens a foreign-content subtree. Everything at or below
    /// it is SVG/MathML, so `className` is not a string there.
    pub(crate) fn enters_foreign_content(tag_lower: &str) -> bool {
        matches!(tag_lower, "svg" | "math")
    }

    /// Extend a parent path with one child segment.
    ///
    /// Returns the empty string — meaning "identity not tracked" — when the
    /// parent is untracked or the child is not an element. Anonymous and text
    /// boxes must never inherit a path.
    pub(crate) fn child_selector_path(selector_path: &str, segment: Option<&str>) -> String {
        match (selector_path.is_empty(), segment) {
            (false, Some(segment)) => {
                let mut path = String::with_capacity(selector_path.len() + 3 + segment.len());
                path.push_str(selector_path);
                path.push_str(" > ");
                path.push_str(segment);
                path
            }
            _ => String::new(),
        }
    }

    /// Compute the selector segment for each child node, aligned by index with
    /// `children`. Non-element nodes yield `None` — they have no identity.
    ///
    /// Done in the parent because `:nth-of-type` needs the full same-tag
    /// sibling count, which a child cannot see from its own position.
    pub(crate) fn child_selector_segments(
        children: &[Rc<Node>],
        parent_is_foreign: bool,
    ) -> Vec<Option<String>> {
        let mut totals: HashMap<Cow<'_, str>, usize> = HashMap::new();
        for child in children {
            if let NodeType::Element { tag_name, .. } = &child.node_type {
                *totals.entry(lower_tag(tag_name)).or_insert(0) += 1;
            }
        }

        let mut seen: HashMap<Cow<'_, str>, usize> = HashMap::new();
        children
            .iter()
            .map(|child| match &child.node_type {
                NodeType::Element {
                    tag_name,
                    attributes,
                    ..
                } => {
                    let tag_lower = lower_tag(tag_name);
                    let index = {
                        let counter = seen.entry(tag_lower.clone()).or_insert(0);
                        *counter += 1;
                        *counter
                    };
                    let total = totals.get(&*tag_lower).copied().unwrap_or(1);
                    let is_foreign = parent_is_foreign || Self::enters_foreign_content(&tag_lower);
                    Some(Self::selector_segment(
                        &tag_lower,
                        attributes,
                        index,
                        total,
                        is_foreign,
                    ))
                }
                _ => None,
            })
            .collect()
    }

}
