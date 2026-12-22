use crate::{
    aspect_ratio_content_height, BoxType, Dimensions, LayoutBox, Position, PositionOffsets,
};
use rustkit_css::{BoxSizing, Float, Length};

/// CSS 2.1 §10.3.7: with `width: auto`, does an out-of-flow box shrink to fit?
///
/// **Precondition: the caller has already established `width` computes to
/// `auto`.** The width test is the caller's `match` arm and is deliberately
/// not restated here, so this predicate has no branch its call site makes
/// unreachable.
///
/// The rule reads as six sub-cases in the spec, but on the auto-width side it
/// collapses to one question: are BOTH `left` and `right` specified? If they
/// are, the equation is solved for width and the box stretches between them
/// (`inset: 0` overlays). In every other combination — both auto, or exactly
/// one of them given — width is shrink-to-fit and the remaining offset is
/// solved afterwards.
///
/// In-flow block boxes are untouched: `width: auto` there fills the
/// containing block (§10.3.3), which is a different rule with the same
/// keyword.
pub(crate) fn auto_width_shrinks_to_fit(position: Position, offsets: &PositionOffsets) -> bool {
    matches!(position, Position::Absolute | Position::Fixed)
        && !(offsets.left.is_some() && offsets.right.is_some())
}

/// CSS 2.1 §10.3.5 shrink-to-fit: `min(max(preferred minimum, available),
/// preferred)`, in CONTENT-box px.
///
/// `available` is the space left for content after the box's own margins,
/// borders and padding — i.e. exactly what the `width: auto` fill path would
/// have used. The intrinsic estimators answer border-box widths, so the same
/// padding+border they added is subtracted back off; taking it from
/// `horizontal_padding_border` rather than from the caller's separately
/// resolved values keeps the two halves of that subtraction from drifting
/// apart on a relative unit.
pub(crate) fn shrink_to_fit_content_width(layout_box: &LayoutBox, available: f32) -> f32 {
    let padding_border = crate::grid::horizontal_padding_border(&layout_box.style);
    // No `.max(0.0)` on the floor, deliberately: `available` is non-negative
    // at every call site, so `.max(available)` already dominates a negative
    // preferred minimum and a clamp here could never change an answer. It was
    // written, measured to survive its own mutation probe, and removed —
    // a guard nothing can hold is decoration.
    let preferred_minimum = crate::grid::own_min_content_width(layout_box) - padding_border;
    // The clamp on the CEILING is load-bearing and is not the same case:
    // `own_max_content_width` answers 0 without adding padding+border back for
    // a `display: none` box, and `.min(preferred)` would then hand back that
    // negative number as the used width.
    let preferred = (crate::grid::own_max_content_width(layout_box) - padding_border).max(0.0);
    preferred_minimum.max(available).min(preferred)
}

impl LayoutBox {
    /// Calculate block width.
    /// The content width an in-flow block's `aspect-ratio` gives its auto
    /// width from a definite height (css-sizing-4 §5.1), or None to fill.
    /// Definite here means a plain length: a percentage height (or a
    /// function that may hold one) is left to fill, since its containing
    /// block's height may be indefinite. Under
    /// `border-box` the ratio is the border box's, so this box's horizontal
    /// padding and border (`padding_border_w`) come off the derived width.
    pub(crate) fn aspect_ratio_width_from_height(
        &self,
        containing_block: &Dimensions,
        percent_base: Option<f32>,
        padding_border_w: f32,
    ) -> Option<f32> {
        let ratio = self.style.aspect_ratio?;
        if !(ratio > 0.0) || !ratio.is_finite() || !matches!(self.box_type, BoxType::Block) {
            return None;
        }
        // A calc() with no percentage term is a length too (Chrome 148:
        // `calc(2em + 4px)`, ratio 2, under an auto-height parent is 72x36).
        let length = match &self.style.height {
            Length::Px(_) | Length::Em(_) | Length::Rem(_) | Length::Vw(_) | Length::Vh(_)
            | Length::Vmin(_) | Length::Vmax(_) | Length::Zero => true,
            Length::Calc(sum) => sum.percent == 0.0,
            _ => false,
        };
        // A percentage (bare, or a calc() term) is definite when the parent
        // hands down a definite base (`percent_base`, the definite height a
        // block's layout receives) and it does not compute to auto (Chrome
        // 148: `height:50%; aspect-ratio:2` in a 200px-tall parent is
        // 200x100). min()/max()/clamp() still fill.
        let percentage = matches!(self.style.height, Length::Percent(_) | Length::Calc(_))
            && !self.percent_height_computes_to_auto();
        let base = match (length, percentage, percent_base) {
            (true, _, _) => containing_block.content.height,
            (false, true, Some(base)) => base,
            _ => return None,
        };
        let height = self.length_to_px(&self.style.height, base);
        Some(if self.style.box_sizing == BoxSizing::BorderBox {
            (height * ratio - padding_border_w).max(0.0)
        } else {
            height * ratio
        })
    }

    /// `calculate_block_width_based` with no definite height handed down:
    /// the tests' entry point (layout itself passes the parent's base).
    #[cfg(test)]
    pub(crate) fn calculate_block_width(&mut self, containing_block: &Dimensions) {
        self.calculate_block_width_based(containing_block, None);
    }

    /// `calculate_block_width` with the definite height the parent hands
    /// down (`layout_with_percent_base`), which a percentage height needs to
    /// give an aspect-ratio width.
    pub(crate) fn calculate_block_width_based(&mut self, containing_block: &Dimensions, percent_base: Option<f32>) {
        let style = &self.style;

        // Get values from style
        let margin_left = self.length_to_px(&style.margin_left, containing_block.content.width);
        let margin_right = self.length_to_px(&style.margin_right, containing_block.content.width);
        let border_left =
            self.length_to_px(&style.border_left_width, containing_block.content.width);
        let border_right =
            self.length_to_px(&style.border_right_width, containing_block.content.width);
        let padding_left = self.length_to_px(&style.padding_left, containing_block.content.width);
        let padding_right = self.length_to_px(&style.padding_right, containing_block.content.width);

        let total_margin_border_padding =
            margin_left + margin_right + border_left + border_right + padding_left + padding_right;

        // Calculate content width
        let content_width = match style.width {
            Length::Auto => {
                let available =
                    (containing_block.content.width - total_margin_border_padding).max(0.0);
                if style.width_max_content {
                    // css-sizing-3 §3.1: `width: max-content` is the box's own max-content size, not
                    // the container's and not clamped to it (CB3c). The estimator returns a
                    // border-box width, so strip this box's padding and border.
                    let pb = border_left + border_right + padding_left + padding_right;
                    (crate::grid::estimate_max_content_width(self) - pb).max(0.0)
                } else if let Some(width) = self.aspect_ratio_width_from_height(
                    containing_block,
                    percent_base,
                    border_left + border_right + padding_left + padding_right,
                ) {
                    // css-sizing-4 §5.1: with a definite height, the ratio
                    // gives the auto width, ahead of fill AND of shrink-to-fit:
                    // a float, inline-block, absolutely positioned box (even
                    // with left and right) or table with `height:100px;
                    // aspect-ratio:2` is 200 wide in Chrome 148, and a ratio
                    // of 10 is 1000 wide in a 600px parent (not clamped).
                    width
                } else if style.display.is_atomic_inline() {
                    // CSS2 §10.3.9: an atomic inline (inline-block/-flex/
                    // -grid) with width:auto shrinks to fit —
                    // min(max(preferred_min, available), preferred) — it
                    // never fills the containing block. The estimators
                    // return border-box widths, so strip this box's own
                    // padding+border to compare in content space.
                    let pb = border_left + border_right + padding_left + padding_right;
                    let preferred = (crate::grid::estimate_max_content_width(self) - pb).max(0.0);
                    let preferred_min =
                        (crate::grid::estimate_min_content_width(self) - pb).max(0.0);
                    preferred_min.max(available.min(preferred))
                } else if auto_width_shrinks_to_fit(
                    self.position,
                    &self.resolved_offsets(containing_block),
                ) {
                    // Out of flow: CSS 2.1 §10.3.7 makes `width: auto`
                    // shrink-to-fit rather than fill. `.footer { position:
                    // fixed; bottom: 1rem }` on new_tab is the corpus's
                    // clearest case: Chrome sizes it to its text at 137.59px,
                    // RustKit stretched it across the whole 1280px viewport.
                    //
                    // Presence of left/right is read through `resolved_offsets`
                    // — the same accessor `apply_position_offsets_absolute`
                    // uses to decide the very same stretch-vs-solve question —
                    // so the two cannot disagree about whether an offset was
                    // specified.
                    //
                    // Known limit, stated rather than hidden: for `position:
                    // fixed` the containing block is the viewport, and this
                    // function is handed the flow parent. That only matters
                    // when it clamps, i.e. when max-content exceeds `available`.
                    shrink_to_fit_content_width(self, available)
                } else if self.float != Float::None || self.style.display.is_table() {
                    // CSS 2.1 §10.3.5: a float with width:auto shrinks to
                    // fit; filling the line would leave nothing beside it.
                    // An auto-width table does too (§17.5.2.2: its max-content
                    // width, clamped to the containing block).
                    shrink_to_fit_content_width(self, available)
                } else if matches!(self.box_type, BoxType::Block)
                    && self.identity.as_ref().is_some_and(|id| id.tag == "button")
                {
                    // HTML rendering §15.5.3: a `<button>` whose inline size
                    // is `auto` takes its fit-content size, whatever its
                    // `display`. A text-only button is a form-control leaf
                    // sized from its label; one with element children is a
                    // block, flex or grid box here, and filled its container:
                    // eBay's `display: flex` header chevron was 2px wide in a
                    // 2px flyout target (Chrome 148: 73, its min-content).
                    shrink_to_fit_content_width(self, available)
                } else {
                    // Fill available space (CSS 2.1 §10.3.3)
                    available
                }
            }
            // css-sizing-3 §3.2: `fit-content` is min(max-content,
            // max(min-content, available)), the shrink-to-fit width, in
            // every context; unlike `auto` it never fills a block. The
            // `_` arm below read it as 0 (`Length::to_px`).
            Length::FitContent => {
                let available =
                    (containing_block.content.width - total_margin_border_padding).max(0.0);
                shrink_to_fit_content_width(self, available)
            }
            _ => {
                let specified_width =
                    self.length_to_px(&style.width, containing_block.content.width);
                // With box-sizing: border-box, the specified width includes padding and border
                self.content_size_for_box_sizing(
                    specified_width,
                    padding_left + padding_right + border_left + border_right,
                )
            }
        };

        // Apply min-width constraint (also respects box-sizing)
        let pb_w = padding_left + padding_right + border_left + border_right;
        let min_width_raw = self.length_to_px(&style.min_width, containing_block.content.width);
        let min_width = if min_width_raw > 0.0 {
            self.content_size_for_box_sizing(min_width_raw, pb_w)
        } else {
            min_width_raw
        };
        let content_width = content_width.max(min_width);

        // Apply max-width constraint (also respects box-sizing)
        let max_width = match style.max_width {
            Length::Auto | Length::Zero => f32::INFINITY,
            _ => {
                let max_width_raw =
                    self.length_to_px(&style.max_width, containing_block.content.width);
                self.content_size_for_box_sizing(max_width_raw, pb_w)
            }
        };
        let content_width = content_width.min(max_width);

        // CSS 2.1 §10.3.3: auto horizontal margins absorb the space left
        // over once the used width is known. With width:auto the content
        // has already consumed all available space (free space is zero),
        // so this only moves boxes whose width came from a specified
        // width or a min/max-width clamp — `margin: 0 auto` centers them.
        // Auto margins resolved to 0.0 above, so free space is computed
        // against the non-auto sides only.
        // Floats are excluded: their auto margins are used as 0 (§10.3.5).
        let margin_left_auto =
            matches!(style.margin_left, Length::Auto) && self.float == Float::None;
        let margin_right_auto =
            matches!(style.margin_right, Length::Auto) && self.float == Float::None;
        let (margin_left, margin_right) = if margin_left_auto || margin_right_auto {
            let free_space = containing_block.content.width
                - content_width
                - border_left
                - border_right
                - padding_left
                - padding_right
                - margin_left
                - margin_right;
            if free_space > 0.0 {
                if margin_left_auto && margin_right_auto {
                    (
                        margin_left + free_space / 2.0,
                        margin_right + free_space / 2.0,
                    )
                } else if margin_left_auto {
                    (margin_left + free_space, margin_right)
                } else {
                    (margin_left, margin_right + free_space)
                }
            } else {
                (margin_left, margin_right)
            }
        } else {
            (margin_left, margin_right)
        };

        // CH2.E7: a classic scrollbar sits between the padding and the
        // border, and comes out of the content box (Chrome): the border
        // box keeps its width. It is its own gutter
        // (`dimensions.scrollbar`), not border, so `clientWidth` (the
        // padding box) excludes it and `borderRightWidth` reads the border.
        let (scrollbar, _) = self.scrollbar_reserve();
        let content_width = (content_width - scrollbar).max(0.0);
        self.dimensions.scrollbar.right = scrollbar;

        self.dimensions.content.width = content_width;
        self.dimensions.margin.left = margin_left;
        self.dimensions.margin.right = margin_right;
        self.dimensions.border.left = border_left;
        self.dimensions.border.right = border_right;
        self.dimensions.padding.left = padding_left;
        self.dimensions.padding.right = padding_right;
    }

    /// Calculate block position.
    pub(crate) fn calculate_block_position(&mut self, containing_block: &Dimensions) {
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

        // Position below the containing block's content
        self.dimensions.content.x = containing_block.content.x
            + self.dimensions.margin.left
            + self.dimensions.border.left
            + self.dimensions.padding.left;

        self.dimensions.content.y = containing_block.content.y
            + containing_block.content.height
            + self.dimensions.margin.top
            + self.dimensions.border.top
            + self.dimensions.padding.top;

        tracing::trace!(
            "calculate_block_position: cb.y={}, cb.height={}, margin_top={}, result_y={}",
            containing_block.content.y,
            containing_block.content.height,
            self.dimensions.margin.top,
            self.dimensions.content.y
        );
    }

    /// Layout block children.
    /// Place an already laid-out float among the floats of its flow
    /// (CSS 2.1 §9.5.1): as far left/right as earlier floats allow, no
    /// higher than `start_y`, moving down until it fits. `floats` is in

    /// CSS 2.1 §10.5: the content height a percentage-height CHILD of this
    /// box resolves against. `Some` only when this box's own height is
    /// definite WITHOUT consulting its children, so it is knowable before
    /// they lay out; `None` means "depends on content".
    ///
    /// This exists because the containing block a child is handed carries the
    /// parent's FLOW CURSOR in `content.height` (the static-position trick in
    /// `layout_block_children_with_collapse`), not the parent's height — so a
    /// percentage child saw 0 and `calculate_block_height` fell back to the
    /// viewport. The same shape as the abspos defect `reanchor_absolute_children`
    /// closes, on the in-flow side.
    ///
    /// `min-height`/`max-height` are deliberately not consulted: they clamp
    /// the used height after children flow, which is exactly the "depends on
    /// content" case the spec makes `auto`.
    /// CSS 2.1 §10.5: when this box's height depends on its content, a
    /// percentage `height` on an in-flow child computes to `auto`. Before
    /// this the child fell back to the viewport: github's `position: fixed`
    /// header holds a `height: 100%` bar, and the header came out 832px tall
    /// where Chrome sizes it to its content.
    ///
    /// Every in-flow parent with no definite height is content-sized (x.com's
    /// `min-h-[440px] > h-full` column took the viewport's 800 too). The one
    /// indefinite parent that keeps the historical viewport fallback is an
    /// auto-height out-of-flow box stretched by `top` + `bottom`, whose
    /// height is definite but not computed here. The root is handed the
    /// initial containing block's height by its caller, so `html { height:
    /// 100% }` stays definite. Out-of-flow children are never marked: their
    /// containing block is a padding box, resolved at re-anchor time.
    pub(crate) fn mark_percent_height_bases(
        &mut self,
        definite_for_children: Option<f32>,
        containing_block: &Dimensions,
    ) {
        let content_sized = definite_for_children.is_none()
            && (self.percent_height_is_auto
                || !matches!(self.position, Position::Absolute | Position::Fixed)
                || (matches!(self.style.height, Length::Auto) && {
                    let offsets = self.resolved_offsets(containing_block);
                    offsets.top.is_none() || offsets.bottom.is_none()
                }));
        for child in &mut self.children {
            child.percent_height_is_auto = content_sized
                && !matches!(child.position, Position::Absolute | Position::Fixed);
        }
    }

    /// Whether this box's `height` carries a percentage that
    /// `percent_height_is_auto` turns into `auto`.
    pub(crate) fn percent_height_computes_to_auto(&self) -> bool {
        self.percent_height_is_auto
            && match &self.style.height {
                Length::Percent(_) => true,
                Length::Calc(sum) => sum.percent != 0.0,
                l @ (Length::Min(_) | Length::Max(_) | Length::Clamp(_)) => {
                    crate::flex::has_percentage(l)
                }
                _ => false,
            }
    }

    /// `base_is_definite`: the caller knows `containing_block_height` is a
    /// definite size, so a zero base is a real 0 rather than "unknown"
    /// (CH2.B7: `height: 100%` under a `height: 0` parent took its content).
    pub(crate) fn definite_content_height_for_children(
        &self,
        containing_block_height: f32,
        base_is_definite: bool,
    ) -> Option<f32> {
        if let Some(html_height) = &self.root_element_height {
            let icb_height = self.viewport.1;
            return match html_height {
                Length::Auto => None,
                Length::Percent(pct) => Some(pct / 100.0 * icb_height),
                other => Some(self.length_to_px(other, icb_height)),
            }
            .map(|h| h.max(0.0));
        }
        if self.percent_height_computes_to_auto() {
            return None;
        }
        let specified = match self.style.height {
            Length::Px(px) => px,
            Length::Percent(pct) if base_is_definite || containing_block_height > 0.0 => {
                pct / 100.0 * containing_block_height
            }
            // A `calc()` height is as definite as the terms it is made of: it
            // needs a base only where it carries a percentage term.
            Length::Calc(ref sum)
                if sum.percent == 0.0 || containing_block_height > 0.0 =>
            {
                self.length_to_px(&self.style.height, containing_block_height)
            }
            Length::Vh(vh) if self.viewport.1 > 0.0 => vh / 100.0 * self.viewport.1,
            Length::Em(em) => em * self.font_size_px(),
            Length::Rem(rem) => rem * rustkit_css::root_font_px(),
            // `min()`, `max()` and `clamp()` are definite on the same terms
            // as `calc()`: a base is needed only for a percentage inside.
            Length::Min(_) | Length::Max(_) | Length::Clamp(_)
                if !crate::flex::has_percentage(&self.style.height)
                    || base_is_definite
                    || containing_block_height > 0.0 =>
            {
                self.length_to_px(&self.style.height, containing_block_height)
            }
            _ => return None,
        };
        let content = if self.style.box_sizing == BoxSizing::BorderBox {
            specified
                - (self.dimensions.padding.top
                    + self.dimensions.padding.bottom
                    + self.dimensions.border.top
                    + self.dimensions.border_with_gutter().bottom)
        } else {
            specified
        };
        // Defensive, and measured to be exactly that: every consumer of this
        // base runs through `calculate_block_height`, whose min-height pass
        // floors a negative content height at 0 anyway, so no assertion can
        // require this clamp (mutation probe M10, 2026-09-20, survived the
        // whole 415-test suite). Kept because a negative CONTENT BOX is not a
        // thing to hand anyone, not because a test needs it.
        Some(content.max(0.0))
    }

    /// Calculate block height.
    /// `percent_base` is the containing block's DEFINITE content height, used
    /// for resolving percentage heights. `None` means the containing block has
    /// no definite height; the historical viewport fallback still applies
    /// there (CSS 2.1 §10.5 makes the value `auto` — see
    /// `an_auto_height_parent_hands_its_percentage_child_no_definite_base`).
    /// `Some(0.0)` is a DEFINITE zero and resolves to zero: a bare `f32` could
    /// not tell the two apart, so a `height: 0` parent handed its percentage
    /// child the viewport.
    pub(crate) fn calculate_block_height(&mut self, percent_base: Option<f32>) {
        // Get padding and border for box-sizing calculations
        let padding_top = self.dimensions.padding.top;
        let padding_bottom = self.dimensions.padding.bottom;
        let border_top = self.dimensions.border.top;
        let border_bottom = self.dimensions.border_with_gutter().bottom;
        let padding_border_height = padding_top + padding_bottom + border_top + border_bottom;
        let is_border_box = self.style.box_sizing == BoxSizing::BorderBox;
        let table_rows_height = self
            .style
            .display
            .is_table()
            .then_some(self.dimensions.content.height);

        // Lifted out of the match so the arm below can read the sum without
        // borrowing `self.style` across the assignment to `self.dimensions`.
        let calc_height = match &self.style.height {
            Length::Calc(sum) => Some(**sum),
            _ => None,
        };

        // If height is explicitly set, use it
        let percent_is_auto = self.percent_height_computes_to_auto();
        match self.style.height {
            // Content-sized parent: the percentage is `auto` (see
            // `mark_percent_height_bases`); the children already set it. As
            // for `auto`, an aspect-ratio gives the height from the width
            // (Chrome 148: `height:50%; aspect-ratio:1` in a 600px-wide
            // auto-height parent is 600x600).
            Length::Percent(_)
            | Length::Calc(_)
            | Length::Min(_)
            | Length::Max(_)
            | Length::Clamp(_)
                if percent_is_auto =>
            {
                let padding_border_width = self.dimensions.padding.left
                    + self.dimensions.padding.right
                    + self.dimensions.border.left
                    + self.dimensions.border_with_gutter().right;
                if let Some(h) = aspect_ratio_content_height(
                    &self.style,
                    self.dimensions.content.width,
                    padding_border_width,
                    padding_border_height,
                ) {
                    self.dimensions.content.height = h;
                }
            }
            Length::Px(h) => {
                // With box-sizing: border-box, specified height includes padding and border
                self.dimensions.content.height =
                    self.content_size_for_box_sizing(h, padding_border_height);
            }
            Length::Percent(pct) => {
                // A definite base resolves the percentage, zero included; with
                // no definite base the viewport fallback stands (unchanged).
                let reference_height = match percent_base {
                    Some(h) => Some(h),
                    None if self.viewport.1 > 0.0 => Some(self.viewport.1),
                    None => None,
                };
                if let Some(reference_height) = reference_height {
                    let specified = pct / 100.0 * reference_height;
                    self.dimensions.content.height =
                        self.content_size_for_box_sizing(specified, padding_border_height);
                }
            }
            Length::Calc(_) => {
                // css-values-3 §8.1: a `calc()` over lengths and percentages
                // IS a length once the percentage basis is known, so it takes
                // exactly the base a bare percentage takes — including the
                // viewport fallback for an indefinite parent. A calc with no
                // percentage term needs no base at all and must not be lost
                // with one: `calc(2em + 4px)` is definite everywhere.
                let sum = calc_height.unwrap_or_default();
                let reference_height = match percent_base {
                    Some(h) => Some(h),
                    None if sum.percent == 0.0 => Some(0.0),
                    None if self.viewport.1 > 0.0 => Some(self.viewport.1),
                    None => None,
                };
                if let Some(reference_height) = reference_height {
                    let specified = self.length_to_px(&self.style.height, reference_height);
                    self.dimensions.content.height =
                        self.content_size_for_box_sizing(specified, padding_border_height);
                }
            }
            Length::Vh(vh) => {
                if self.viewport.1 > 0.0 {
                    let specified = vh / 100.0 * self.viewport.1;
                    self.dimensions.content.height =
                        self.content_size_for_box_sizing(specified, padding_border_height);
                }
            }
            Length::Em(em) => {
                let specified = em * self.font_size_px();
                self.dimensions.content.height =
                    self.content_size_for_box_sizing(specified, padding_border_height);
            }
            Length::Rem(rem) => {
                let specified = rem * rustkit_css::root_font_px();
                self.dimensions.content.height =
                    self.content_size_for_box_sizing(specified, padding_border_height);
            }
            // The comparison functions are lengths too, resolved like
            // `calc()`: a percentage inside takes the base a bare percentage
            // takes (viewport fallback included); without one no base is
            // needed. They fell to the `auto` arm, so every `height: clamp()`
            // laid out at its content height (perplexity's empty spacer
            // `clamp(10rem, calc(60vh - 10rem), 40vh)` stayed 0 tall). A
            // percentage against a content-sized parent took the
            // `percent_is_auto` arm above already.
            Length::Min(_) | Length::Max(_) | Length::Clamp(_) => {
                let reference_height = match percent_base {
                    Some(h) => Some(h),
                    None if !crate::flex::has_percentage(&self.style.height) => Some(0.0),
                    None if self.viewport.1 > 0.0 => Some(self.viewport.1),
                    None => None,
                };
                if let Some(reference_height) = reference_height {
                    let specified = self
                        .length_to_px(&self.style.height, reference_height)
                        .max(0.0);
                    self.dimensions.content.height =
                        self.content_size_for_box_sizing(specified, padding_border_height);
                }
            }
            // The other viewport units are lengths like `vh`: they fell to
            // the `auto` arm, so `height: 2vw` was content-sized.
            Length::Vw(_) | Length::Vmin(_) | Length::Vmax(_) => {
                let specified = self.length_to_px(&self.style.height, 0.0);
                self.dimensions.content.height =
                    self.content_size_for_box_sizing(specified, padding_border_height);
            }
            _ => {
                // Auto or Zero - content.height was set by layout_block_children
                // But if aspect-ratio is set and we have a width, calculate height from it
                let padding_border_width = self.dimensions.padding.left
                    + self.dimensions.padding.right
                    + self.dimensions.border.left
                    + self.dimensions.border_with_gutter().right;
                if let Some(h) = aspect_ratio_content_height(
                    &self.style,
                    self.dimensions.content.width,
                    padding_border_width,
                    padding_border_height,
                ) {
                    self.dimensions.content.height = h;
                }
                // `-webkit-line-clamp: N` on an auto height: the box ends
                // at its Nth line box; the rest is overflow.
                if self.style.height == Length::Auto {
                    if let Some(bottom) = self
                        .style
                        .line_clamp()
                        .and_then(|n| self.line_clamp_bottom(n))
                    {
                        self.dimensions.content.height =
                            (bottom - self.dimensions.content.y).max(0.0);
                    }
                }
            }
        }

        // Apply min-height constraint (also respects box-sizing)
        let min_height_raw = self.resolve_viewport_height_bound(&self.style.min_height, 0.0);
        let min_height = if min_height_raw > 0.0 {
            self.content_size_for_box_sizing(min_height_raw, padding_border_height)
        } else {
            min_height_raw
        };
        if self.dimensions.content.height < min_height {
            self.dimensions.content.height = min_height;
        }

        // Apply max-height constraint (also respects box-sizing)
        let max_height_raw =
            self.resolve_viewport_height_bound(&self.style.max_height, f32::INFINITY);
        let max_height = if max_height_raw < f32::INFINITY {
            self.content_size_for_box_sizing(max_height_raw, padding_border_height)
        } else {
            max_height_raw
        };
        // min-height wins over a smaller max-height (CSS 2.1 §10.7); applied
        // in this order without the floor, max won (CH2.B7: `min-height:
        // 30px; max-height: 20px` was 20 tall, Chromium 30).
        if self.dimensions.content.height > max_height.max(min_height) {
            self.dimensions.content.height = max_height.max(min_height);
        }
        // A table's specified height is a minimum (CSS 2.1 §17.5.3): its
        // rows, laid out by table.rs before this runs, are never cut.
        if let Some(rows) = table_rows_height {
            self.dimensions.content.height = self.dimensions.content.height.max(rows);
        }
        // CH2.E7: a horizontal scrollbar comes out of a specified height
        // (border-box sizing already took it out with the border, through
        // `border_with_gutter`); an auto height grows by it instead.
        let (_, bar) = self.scrollbar_reserve();
        if bar > 0.0 && !is_border_box && !matches!(self.style.height, Length::Auto) {
            self.dimensions.content.height = (self.dimensions.content.height - bar).max(0.0);
        }
    }

    /// css-overflow-4 §4.2 (legacy `-webkit-line-clamp`): the bottom of
    /// this block's `n`th line box, counting the line boxes of its in-flow
    /// descendants in block order; `None` when it has `n` or fewer. There
    /// is no line box model, so the lines are recovered from what sits on
    /// them: text fragments and atomic inlines. Those on one line overlap
    /// vertically; consecutive lines only touch.
    pub(crate) fn line_clamp_bottom(&self, n: u32) -> Option<f32> {
        fn collect(b: &LayoutBox, bands: &mut Vec<(f32, f32)>) {
            for c in &b.children {
                if matches!(c.position, Position::Absolute | Position::Fixed)
                    || c.float != Float::None
                {
                    continue;
                }
                match &c.box_type {
                    BoxType::Text(_) => match c.text_line_fragments() {
                        Some(f) => bands.extend(f.iter().map(|r| (r.y, r.y + r.height))),
                        None => {
                            let r = c.dimensions.content;
                            bands.push((r.y, r.y + r.height));
                        }
                    },
                    BoxType::LineBreak => {}
                    _ if c.is_atomic_line_member() => {
                        let r = c.dimensions.margin_box();
                        bands.push((r.y, r.y + r.height));
                    }
                    _ => collect(c, bands),
                }
            }
        }
        let mut bands = Vec::new();
        collect(self, &mut bands);
        bands.retain(|(top, bottom)| bottom > top);
        bands.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut lines: Vec<(f32, f32)> = Vec::new();
        for (top, bottom) in bands {
            match lines.last_mut() {
                Some(line) if top < line.1 - 0.5 => line.1 = line.1.max(bottom),
                _ => lines.push((top, bottom)),
            }
        }
        (n >= 1 && lines.len() > n as usize).then(|| lines[n as usize - 1].1)
    }

    /// Computed `font-size` in px, defaulting to 16px for non-px lengths.
    #[inline]
    pub(crate) fn font_size_px(&self) -> f32 {
        match self.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        }
    }

    /// Convert a specified length to content size according to `box-sizing`.
    #[inline]
    pub(crate) fn content_size_for_box_sizing(&self, specified: f32, padding_border: f32) -> f32 {
        if self.style.box_sizing == BoxSizing::BorderBox {
            (specified - padding_border).max(0.0)
        } else {
            specified
        }
    }

    /// Resolve a `min-height` or `max-height` length against the viewport height.
    fn resolve_viewport_height_bound(&self, length: &Length, fallback: f32) -> f32 {
        match *length {
            Length::Px(px) => px,
            Length::Vh(vh) => vh / 100.0 * self.viewport.1,
            Length::Percent(pct) => pct / 100.0 * self.viewport.1,
            // Same basis as the `Percent` arm above, deliberately: a `calc()`
            // is a length, so it must not resolve against a different
            // reference from the bare percentage sitting next to it. (That
            // basis is `self.viewport.1` rather than `percent_base` here —
            // a pre-existing inconsistency with the height arm, left as it is
            // so this change carries one rule and not two.)
            Length::Calc(_)
            | Length::Em(_)
            | Length::Rem(_)
            | Length::Vw(_)
            | Length::Vmin(_)
            | Length::Vmax(_)
            | Length::Min(_)
            | Length::Max(_)
            | Length::Clamp(_) => self.length_to_px(length, self.viewport.1),
            _ => fallback,
        }
    }

    /// Convert a Length to pixels.
    pub(crate) fn length_to_px(&self, length: &Length, container_size: f32) -> f32 {
        length.to_px_with_viewport(
            self.font_size_px(),
            rustkit_css::root_font_px(),
            container_size,
            self.viewport.0,
            self.viewport.1,
        )
    }
}
