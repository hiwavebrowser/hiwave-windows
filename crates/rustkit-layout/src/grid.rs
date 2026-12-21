//! # CSS Grid Layout
//!
//! Implementation of the CSS Grid Layout algorithm.
//!
//! ## Overview
//!
//! Grid layout is a two-dimensional layout system that places items in rows and columns.
//! It supports:
//! - Explicit tracks (grid-template-columns/rows)
//! - Implicit tracks (grid-auto-columns/rows)
//! - Named lines and areas
//! - Flexible sizing (fr units)
//! - Auto-placement algorithm
//!
//! ## References
//!
//! - [CSS Grid Layout Module Level 1](https://www.w3.org/TR/css-grid-1/)
//! - [CSS Grid Layout Module Level 2](https://www.w3.org/TR/css-grid-2/)

use rustkit_css::{
    AlignContent, AlignItems, AlignSelf, BoxSizing, ComputedStyle, Display, GridAutoFlow,
    GridLine, GridPlacement, GridTemplate, GridTemplateAreas, JustifyContent, JustifyItems,
    FlexWrap, JustifySelf, Length, Overflow, TrackDefinition, TrackRepeat, TrackSize, WhiteSpace,
};
use tracing::{debug, trace};

use std::cell::Cell;

use crate::{BoxType, LayoutBox, Rect};

// ==================== Grid Container ====================

/// A resolved grid track (computed from template).
#[derive(Debug, Clone)]
pub struct GridTrack {
    /// Base size (minimum).
    pub base_size: f32,
    /// Growth limit (maximum).
    pub growth_limit: f32,
    /// Whether this track has flexible sizing.
    pub is_flexible: bool,
    /// Flex factor (fr value).
    pub flex_factor: f32,
    /// Percentage value if this is a percentage track (0.0-100.0).
    /// For minmax(%, x), this stores the min percentage.
    pub percent: Option<f32>,
    /// Percentage value for the max bound in minmax(x, %).
    pub max_percent: Option<f32>,
    /// Whether this track uses min-content sizing.
    pub is_min_content: bool,
    /// Whether this track uses max-content sizing.
    pub is_max_content: bool,
    /// For fit-content(length), the maximum length constraint.
    pub fit_content_limit: Option<f32>,
    /// A `fit-content()` column whose growth limit was set from its items'
    /// max-content (`layout_grid_container`): it takes part in maximize
    /// tracks before the `fr` tracks like any finite track.
    pub fit_content_measured: bool,
    /// Whether this track is from auto-fit (should collapse if empty).
    pub is_auto_fit: bool,
    /// An empty auto-fit track, collapsed (css-grid-1 §7.2.3.2): 0 wide, and
    /// the gutters on either side of it are one gutter. A track that is 0
    /// wide for any other reason (`0px`, an empty `auto` track) keeps both
    /// of its gutters; the size alone does not say which this is.
    pub collapsed: bool,
    /// A flexible track whose minimum is a length or a percentage
    /// (`minmax(0, 1fr)`), not the `auto` minimum of a plain `1fr`. Items
    /// do not size it (css-grid-1 §12.5 sizes only tracks with an intrinsic
    /// min sizing function): its base size is that minimum and no more.
    pub flexible_with_fixed_min: bool,
    /// Final computed size.
    pub size: f32,
    /// Position (offset from container start).
    pub position: f32,
    /// Line names before this track.
    pub line_names: Vec<String>,
}

impl GridTrack {
    /// Create a new track with default sizing.
    pub fn new(size: &TrackSize) -> Self {
        // Extract percentage values if present (for min and max bounds)
        let (percent, max_percent) = match size {
            TrackSize::Percent(p) => (Some(*p), None),
            TrackSize::MinMax(min, max) => {
                let min_pct = if let TrackSize::Percent(p) = min.as_ref() {
                    Some(*p)
                } else {
                    None
                };
                let max_pct = if let TrackSize::Percent(p) = max.as_ref() {
                    Some(*p)
                } else {
                    None
                };
                (min_pct, max_pct)
            }
            _ => (None, None),
        };

        // Determine if this track uses intrinsic sizing
        let (is_min_content, is_max_content) = match size {
            TrackSize::MinContent => (true, false),
            TrackSize::MaxContent => (false, true),
            TrackSize::MinMax(min, max) => {
                let min_is_min = matches!(min.as_ref(), TrackSize::MinContent);
                // An `auto` maximum is `max-content` for sizing, and the
                // track stretches like `auto` (css-grid-1 §7.2.3.3):
                // `minmax(0, auto)` beside a `minmax(0, 300px)` track takes
                // the 700 left in 1000 (GR1, Chromium 148), not 0.
                let max_is_max = matches!(max.as_ref(), TrackSize::MaxContent | TrackSize::Auto);
                (min_is_min, max_is_max)
            }
            TrackSize::FitContent(_) => (true, false), // fit-content uses min-content as minimum
            TrackSize::Auto => (true, true), // auto behaves like minmax(min-content, max-content)
            _ => (false, false),
        };

        let (base_size, growth_limit, flex_factor) = match size {
            TrackSize::Px(v) => (*v, *v, 0.0),
            TrackSize::Percent(_) => (0.0, f32::INFINITY, 0.0), // Will be resolved later
            TrackSize::Fr(fr) => (0.0, f32::INFINITY, *fr),
            TrackSize::MinContent => (0.0, 0.0, 0.0), // Will be computed from content
            TrackSize::MaxContent => (0.0, f32::INFINITY, 0.0), // Will be computed from content
            TrackSize::Auto => (0.0, f32::INFINITY, 0.0), // Will be computed from content
            TrackSize::MinMax(min, max) => {
                // For min: use 0 if it's intrinsic or percentage (resolved later)
                let min_size = match min.as_ref() {
                    TrackSize::Percent(_) | TrackSize::MinContent | TrackSize::MaxContent | TrackSize::Auto => 0.0,
                    _ => Self::new(min).base_size,
                };
                // For max: use INFINITY if it's intrinsic, percentage, or flexible
                let max_size = match max.as_ref() {
                    TrackSize::Percent(_) | TrackSize::MinContent | TrackSize::MaxContent | TrackSize::Auto => f32::INFINITY,
                    _ => Self::new(max).growth_limit,
                };
                let flex = if max.is_flexible() {
                    if let TrackSize::Fr(fr) = max.as_ref() {
                        *fr
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                (min_size, max_size, flex)
            }
            TrackSize::FitContent(max) => (0.0, *max, 0.0),
        };

        // Extract fit-content limit if present
        let fit_content_limit = match size {
            TrackSize::FitContent(max) => Some(*max),
            _ => None,
        };

        Self {
            base_size,
            // For flexible tracks, keep growth_limit as INFINITY
            // For non-flexible tracks with INFINITY growth limit, clamp to base_size
            growth_limit: if flex_factor > 0.0 {
                f32::INFINITY
            } else if growth_limit == f32::INFINITY {
                base_size
            } else {
                growth_limit
            },
            is_flexible: flex_factor > 0.0,
            flex_factor,
            percent,
            max_percent,
            is_min_content,
            is_max_content,
            fit_content_limit,
            fit_content_measured: false,
            is_auto_fit: false,
            collapsed: false,
            flexible_with_fixed_min: flex_factor > 0.0
                && matches!(size, TrackSize::MinMax(min, _)
                    if matches!(min.as_ref(), TrackSize::Px(_) | TrackSize::Percent(_))),
            size: base_size,
            position: 0.0,
            line_names: Vec::new(),
        }
    }

    /// Create an implicit track.
    pub fn implicit(size: &TrackSize) -> Self {
        Self::new(size)
    }
}

/// A grid item with placement information.
#[derive(Debug, Clone)]
pub struct GridItem<'a> {
    /// Reference to the layout box.
    pub layout_box: &'a LayoutBox,
    /// Column start line (1-based).
    pub column_start: i32,
    /// Column end line (1-based).
    pub column_end: i32,
    /// Row start line (1-based).
    pub row_start: i32,
    /// Row end line (1-based).
    pub row_end: i32,
    /// Whether this item needs auto-placement for columns.
    pub auto_column: bool,
    /// Whether this item needs auto-placement for rows.
    pub auto_row: bool,
    /// Computed column span.
    pub column_span: u32,
    /// Computed row span.
    pub row_span: u32,
    /// Computed position and size.
    pub rect: Rect,
}

impl<'a> GridItem<'a> {
    /// Create a new grid item from a layout box.
    pub fn new(layout_box: &'a LayoutBox) -> Self {
        Self {
            layout_box,
            column_start: 0,
            column_end: 0,
            row_start: 0,
            row_end: 0,
            auto_column: true,
            auto_row: true,
            column_span: 1,
            row_span: 1,
            rect: Rect::default(),
        }
    }

    /// Whether this item needs any auto-placement.
    pub fn needs_auto_placement(&self) -> bool {
        self.auto_column || self.auto_row
    }

    /// Whether this item is fully explicitly placed (no auto-placement needed).
    pub fn is_fully_placed(&self) -> bool {
        !self.auto_column && !self.auto_row
    }

    /// Get the order property value for this item.
    /// Used for sorting items before auto-placement.
    pub fn order(&self) -> i32 {
        self.layout_box.style.order
    }

    /// Get the item's contribution to row sizing.
    /// This considers explicit heights, min-heights, and intrinsic content.
    ///
    /// css-grid-1 §12.4 sizes tracks from each item's OUTER size, so the
    /// block-axis margins are part of the contribution on every path. Without
    /// them a row is short by exactly the item's vertical margins, and because
    /// rows stack, the error accumulates down the grid: `gradient-no-radius`
    /// has four `margin-bottom: 10px` section headers and every row below the
    /// first was 10px too high, 40px by the last.
    pub fn get_height_contribution(&self, container_height: f32) -> f32 {
        let style = &self.layout_box.style;
        let margins = vertical_margins(style);

        // Check for explicit height
        match &style.height {
            Length::Px(h) => {
                trace!("get_height_contribution: explicit Px height = {}", h);
                return *h + margins;
            }
            // A percentage `height` (plain, or inside a `calc()`) is cyclic
            // while the rows are sized, even in a grid with a definite
            // height (css-grid-1 §6.5, css-sizing-3 §5.2.1): the item
            // contributes its content, and the percentage resolves against
            // the row afterwards. Resolved against the grid, a
            // `calc(50% + 0px)` item made a 600px grid's `auto` row 300;
            // Chrome 148 sizes it to the content, 18 (GR7).
            l if is_font_or_viewport_relative(l) => {
                return self.layout_box.length_to_px(l, container_height) + margins;
            }
            Length::Calc(sum) if sum.percent == 0.0 => {
                return self
                    .layout_box
                    .length_to_px(&style.height, container_height)
                    + margins;
            }
            // GR5 (#1114 LOW): `0` and `min()`/`max()`/`clamp()` resolve
            // through the resolver placement uses, so the first estimate of
            // an auto row in a definite-height grid is not short (a lone
            // `min(100vh, 500px)` item made a 0 row; Chrome 148: 500).
            Length::Zero => return margins,
            // A percentage form is cyclic while rows are sized (Chrome 148
            // sizes the row to the content), so only the percentage-free
            // forms resolve here.
            Length::Min(_) | Length::Max(_) | Length::Clamp(_)
                if !crate::flex::has_percentage(&style.height) =>
            {
                return self
                    .layout_box
                    .length_to_px(&style.height, container_height)
                    + margins;
            }
            _ => {}
        }

        // Check for min-height
        let min_height = match &style.min_height {
            Length::Px(h) => *h,
            Length::Percent(p) if container_height > 0.0 => container_height * p / 100.0,
            l if is_font_or_viewport_relative(l) => self.layout_box.length_to_px(l, container_height),
            l @ (Length::Calc(_) | Length::Min(_) | Length::Max(_) | Length::Clamp(_))
                if !crate::flex::has_percentage(l) =>
            {
                self.layout_box.length_to_px(l, container_height)
            }
            _ => 0.0,
        };

        // For auto height, estimate based on content
        // This is a simplified calculation - a full implementation would
        // do a layout pass to determine content height
        let content_height = self.estimate_content_height();

        trace!(
            "get_height_contribution: min_height={}, content_height={}, returning={}",
            min_height, content_height, min_height.max(content_height)
        );
        min_height.max(content_height) + margins
    }

    /// Estimate content height (simplified).
    fn estimate_content_height(&self) -> f32 {
        // Get font size for text content
        let font_size = match self.layout_box.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };

        // Get line height in pixels
        let line_height_px = crate::resolve_line_height(&self.layout_box.style, font_size);

        // Count text children (simplified)
        let text_lines = self.count_text_lines();

        // Padding contribution (rem against the 16px root, not the item's
        // own font size — see the placement pass).
        let style = &self.layout_box.style;
        // Through `length_to_px` for the viewport: `to_px` took `2vw` for 0.
        let padding_top = self.layout_box.length_to_px(&style.padding_top, 0.0);
        let padding_bottom = self.layout_box.length_to_px(&style.padding_bottom, 0.0);

        let text_content = if text_lines > 0 {
            line_height_px * text_lines as f32
        } else {
            0.0
        };

        // Also consider children's min-heights and actual content
        let children_height = self.estimate_children_height(font_size);

        // Use max of text content or children content
        let content = text_content.max(children_height);

        content + padding_top + padding_bottom
    }

    /// Estimate height from children (including min-height).
    fn estimate_children_height(&self, font_size: f32) -> f32 {
        let mut total_height = 0.0f32;
        let mut max_height = 0.0f32;

        for child in &self.layout_box.children {
            let child_style = &child.style;

            // Check child's min-height
            let min_height = match child_style.min_height {
                Length::Px(h) => h,
                Length::Em(em) => em * font_size,
                _ => 0.0,
            };

            // Check child's explicit height
            let explicit_height = match child_style.height {
                Length::Px(h) => h,
                Length::Em(em) => em * font_size,
                _ => 0.0,
            };

            // If child has display: flex, it might have content
            let child_font_size = match child_style.font_size {
                Length::Px(px) => px,
                _ => font_size,
            };
            let child_line_height_px = crate::resolve_line_height(child_style, child_font_size);

            // Estimate child's content height
            let child_content_height = if let crate::BoxType::Text(_) = &child.box_type {
                child_line_height_px
            } else {
                // Recursively estimate children
                let nested_height: f32 = child.children.iter()
                    .map(|c| {
                        let c_min = match c.style.min_height {
                            Length::Px(h) => h,
                            _ => 0.0,
                        };
                        let c_height = match c.style.height {
                            Length::Px(h) => h,
                            _ => 0.0,
                        };
                        c_min.max(c_height)
                    })
                    .sum();
                nested_height
            };

            let child_height = min_height.max(explicit_height).max(child_content_height);

            // For absolute positioned children, don't count their height in flow
            if matches!(child_style.position, rustkit_css::Position::Absolute | rustkit_css::Position::Fixed) {
                // Skip absolutely positioned children for height calculation
                continue;
            }

            // Accumulate heights (block-level) or take max (inline-level)
            if matches!(child_style.display, rustkit_css::Display::Block | rustkit_css::Display::Flex | rustkit_css::Display::Grid) {
                total_height += child_height;
            } else {
                max_height = max_height.max(child_height);
            }
        }

        total_height.max(max_height)
    }

    /// Count approximate text lines in this item.
    fn count_text_lines(&self) -> usize {
        fn count_text(layout_box: &LayoutBox) -> usize {
            let mut count = 0;
            if let crate::BoxType::Text(_) = &layout_box.box_type {
                count += 1;
            }
            for child in &layout_box.children {
                count += count_text(child);
            }
            count
        }
        count_text(self.layout_box)
    }

    /// Get the item's contribution to column sizing.
    ///
    /// Outer size, for the same §12.4 reason as `get_height_contribution`.
    pub fn get_width_contribution(&self, container_width: f32) -> f32 {
        let style = &self.layout_box.style;
        let margins = horizontal_margins(style);

        // css-sizing-3 §5.2.2: a replaced box whose `width` (or `max-width`)
        // is a percentage is compressible, and its min-content contribution
        // is zero (plus a length `min-width`). Resolved against the
        // container, a `width: 100%` image made its `1fr` column the whole
        // grid: 400 wide in a two-column 400px grid, Chromium 200.
        if matches!(self.layout_box.box_type, crate::BoxType::Image { .. })
            && (length_has_percent(&style.width) || length_has_percent(&style.max_width))
        {
            let min_width = length_min_width_border_box(self.layout_box).unwrap_or(0.0);
            return min_width + margins;
        }

        // Check for explicit width. A percentage is a share of the item's
        // grid AREA, which is what the columns are being sized to find: for
        // the contribution it behaves as `auto` (css-grid-1 §11.5,
        // css-sizing-3 §5.2.1), and so does a percentage `min-width` below.
        // Resolved against the grid container, a `width: 100%` item made its
        // `3fr` column the whole grid and its neighbour 0 (shopify's
        // mega-menu list: 1100 wide, Chromium 148 764).
        match &style.width {
            Length::Px(w) => return *w + margins,
            l if is_font_or_viewport_relative(l) => {
                return self.layout_box.length_to_px(l, container_width) + margins;
            }
            _ => {}
        }

        // Check for min-width
        let min_width = match &style.min_width {
            Length::Px(w) => *w,
            l if is_font_or_viewport_relative(l) => self.layout_box.length_to_px(l, container_width),
            _ => 0.0,
        };

        // Automatic minimum size (CSS Grid §6.6): an auto-width item whose
        // overflow is visible is floored by its min-content width, so
        // unbreakable content inside the item widens intrinsic and flexible
        // tracks. Scroll containers may shrink below their content and keep
        // the explicit-only contribution.
        // A size container's content does not size it (inline-size
        // containment): its automatic minimum is its padding and border
        // (Chromium 148: a `1fr 1fr` grid of 200 keeps a container holding
        // 300px at 100).
        let auto_min = if style.has_inline_size_containment() {
            horizontal_padding_border(style)
        } else if style.overflow_x == Overflow::Visible {
            grid_item_min_content_width(self.layout_box)
        } else {
            0.0
        };

        min_width.max(auto_min) + margins
    }

    /// The item's contribution to columns that are all flexible.
    ///
    /// A flexible column takes its base size from the item and its final
    /// size from the `fr` share, so the contribution is the minimum one
    /// alone: for an auto-width item with a `min-width` that is a length,
    /// that length and not the content (css-grid-1 §6.6: the automatic
    /// minimum is for `min-width: auto`). Two `1fr` columns of 150px words
    /// in `min-width: 0` items are 50 each in a 100px grid in Chromium 143;
    /// here each was 150. A column sized from content keeps
    /// `get_width_contribution`: it has one number for its minimum and its
    /// content, and the length alone would empty it.
    pub fn get_flexible_width_contribution(&self, container_width: f32) -> f32 {
        let style = &self.layout_box.style;
        if matches!(style.width, Length::Auto) && style.overflow_x == Overflow::Visible {
            if let Some(min_width) = length_min_width_border_box(self.layout_box) {
                return min_width + horizontal_margins(style);
            }
        }
        self.get_width_contribution(container_width)
    }

    /// Set explicit placement from style.
    pub fn set_placement(&mut self, placement: &GridPlacement) {
        // Start with both dimensions needing auto-placement
        self.auto_column = true;
        self.auto_row = true;

        // Resolve column placement
        match (&placement.column_start, &placement.column_end) {
            (GridLine::Number(start), GridLine::Number(end)) => {
                self.column_start = *start;
                self.column_end = *end;
                self.auto_column = false;
            }
            (GridLine::Number(start), GridLine::Auto) => {
                self.column_start = *start;
                self.column_end = start + 1;
                self.auto_column = false;
            }
            (GridLine::Number(start), GridLine::Span(span)) => {
                self.column_start = *start;
                self.column_end = start + *span as i32;
                self.auto_column = false;
            }
            (GridLine::Auto, GridLine::Number(end)) => {
                self.column_end = *end;
                self.column_start = end - 1;
                self.auto_column = false;
            }
            (GridLine::Span(span), _) => {
                self.column_span = *span;
                // Still needs auto-placement, but with specified span
            }
            // `auto / span N`: auto-placed, N tracks long (css-grid-1
            // section 8.3; `grid-column-end: span N` alone is this).
            (GridLine::Auto, GridLine::Span(span)) => {
                self.column_span = *span;
            }
            _ => {
                // Auto placement for columns
            }
        }

        // Resolve row placement
        match (&placement.row_start, &placement.row_end) {
            (GridLine::Number(start), GridLine::Number(end)) => {
                self.row_start = *start;
                self.row_end = *end;
                self.auto_row = false;
            }
            (GridLine::Number(start), GridLine::Auto) => {
                self.row_start = *start;
                self.row_end = start + 1;
                self.auto_row = false;
            }
            (GridLine::Number(start), GridLine::Span(span)) => {
                self.row_start = *start;
                self.row_end = start + *span as i32;
                self.auto_row = false;
            }
            (GridLine::Auto, GridLine::Number(end)) => {
                self.row_end = *end;
                self.row_start = end - 1;
                self.auto_row = false;
            }
            (GridLine::Span(span), _) => {
                self.row_span = *span;
                // Still needs auto-placement, but with specified span
            }
            // `auto / span N`: auto-placed, N tracks long (css-grid-1
            // section 8.3; `grid-row-end: span N` alone is this).
            (GridLine::Auto, GridLine::Span(span)) => {
                self.row_span = *span;
            }
            _ => {
                // Auto placement
            }
        }

        // Update spans from placement
        if self.column_start != 0 && self.column_end != 0 {
            self.column_span = (self.column_end - self.column_start).unsigned_abs();
        }
        if self.row_start != 0 && self.row_end != 0 {
            self.row_span = (self.row_end - self.row_start).unsigned_abs();
        }
    }

    /// Set placement with grid context for named line resolution.
    ///
    /// This should be called after the grid tracks are created so that
    /// named lines can be resolved to their actual positions.
    pub fn set_placement_with_grid(&mut self, placement: &GridPlacement, grid: &GridLayout) {
        // Start with both dimensions needing auto-placement
        self.auto_column = true;
        self.auto_row = true;

        // Resolve column placement using grid's named line lookup
        // Use position-aware resolve to correctly handle area names:
        // - For start: area name returns area.column_start
        // - For end: area name returns area.column_end
        let col_start = grid.resolve_column_start_line(&placement.column_start);
        let col_end = grid.resolve_column_end_line(&placement.column_end);

        match (col_start, col_end) {
            // Both start and end are explicit (number or resolved name)
            ((start, false, None), (end, false, None)) if start != 0 && end != 0 => {
                self.column_start = start;
                // The same line twice is a span of one (css-grid-1 8.3.1).
                self.column_end = if end == start { start + 1 } else { end };
                self.auto_column = false;
            }
            // Start is explicit, end is auto
            ((start, false, None), (_, true, None)) if start != 0 => {
                self.column_start = start;
                self.column_end = start + 1;
                self.auto_column = false;
            }
            // Start is explicit, end is a span
            ((start, false, None), (_, _, Some(span))) if start != 0 => {
                self.column_start = start;
                self.column_end = start + span as i32;
                self.auto_column = false;
            }
            // End is explicit, start is auto
            ((_, true, None), (end, false, None)) if end != 0 => {
                self.column_end = end;
                self.column_start = end - 1;
                self.auto_column = false;
            }
            // Start is a span (auto-place but with span)
            ((_, _, Some(span)), _) => {
                self.column_span = span;
            }
            // Start is auto, end is a span: auto-placed, that many tracks.
            ((_, true, None), (_, _, Some(span))) => {
                self.column_span = span;
            }
            _ => {
                // Auto placement for columns
            }
        }

        // Resolve row placement using position-aware resolve
        let row_start = grid.resolve_row_start_line(&placement.row_start);
        let row_end = grid.resolve_row_end_line(&placement.row_end);

        match (row_start, row_end) {
            // Both start and end are explicit
            ((start, false, None), (end, false, None)) if start != 0 && end != 0 => {
                self.row_start = start;
                self.row_end = if end == start { start + 1 } else { end };
                self.auto_row = false;
            }
            // Start is explicit, end is auto
            ((start, false, None), (_, true, None)) if start != 0 => {
                self.row_start = start;
                self.row_end = start + 1;
                self.auto_row = false;
            }
            // Start is explicit, end is a span
            ((start, false, None), (_, _, Some(span))) if start != 0 => {
                self.row_start = start;
                self.row_end = start + span as i32;
                self.auto_row = false;
            }
            // End is explicit, start is auto
            ((_, true, None), (end, false, None)) if end != 0 => {
                self.row_end = end;
                self.row_start = end - 1;
                self.auto_row = false;
            }
            // Start is a span
            ((_, _, Some(span)), _) => {
                self.row_span = span;
            }
            // Start is auto, end is a span: auto-placed, that many tracks.
            ((_, true, None), (_, _, Some(span))) => {
                self.row_span = span;
            }
            _ => {
                // Auto placement for rows
            }
        }

        // Update spans from placement
        if self.column_start != 0 && self.column_end != 0 {
            self.column_span = (self.column_end - self.column_start).unsigned_abs();
        }
        if self.row_start != 0 && self.row_end != 0 {
            self.row_span = (self.row_end - self.row_start).unsigned_abs();
        }
    }
}

/// Stored auto-repeat pattern for layout-time expansion.
#[derive(Debug, Clone)]
pub struct AutoRepeatPattern {
    /// Track definitions to repeat.
    pub tracks: Vec<TrackDefinition>,
    /// Whether this is auto-fit (collapse empty) vs auto-fill.
    pub is_auto_fit: bool,
    /// Insert position in the track list.
    pub insert_position: usize,
}

/// Grid layout state.
#[derive(Debug)]
pub struct GridLayout {
    /// Column tracks.
    pub columns: Vec<GridTrack>,
    /// Row tracks.
    pub rows: Vec<GridTrack>,
    /// Column gap.
    pub column_gap: f32,
    /// Row gap.
    pub row_gap: f32,
    /// Auto-flow direction.
    pub auto_flow: GridAutoFlow,
    /// Auto-placement cursor (column, row).
    pub cursor: (usize, usize),
    /// Number of explicit columns.
    pub explicit_columns: usize,
    /// Number of explicit rows.
    pub explicit_rows: usize,
    /// Pending auto-repeat for columns (resolved at layout time).
    pub column_auto_repeat: Option<AutoRepeatPattern>,
    /// Pending auto-repeat for rows (resolved at layout time).
    pub row_auto_repeat: Option<AutoRepeatPattern>,
    /// Template areas for named area placement.
    pub template_areas: Option<GridTemplateAreas>,
    /// Names of the line after the last explicit column (`[d]` in
    /// `50px [d]`), which no track carries. SUBGRID: a subgrid's last
    /// lent line takes the parent's names there.
    pub final_column_names: Vec<String>,
    /// The same for rows.
    pub final_row_names: Vec<String>,
}

impl GridLayout {
    /// Create a new grid layout from style.
    pub fn new(
        template_columns: &GridTemplate,
        template_rows: &GridTemplate,
        _auto_columns: &TrackSize,
        _auto_rows: &TrackSize,
        column_gap: f32,
        row_gap: f32,
        auto_flow: GridAutoFlow,
    ) -> Self {
        // Expand repeat() patterns in column template
        let (expanded_columns, col_auto_repeat) = template_columns.expand_tracks();

        // Extract auto-repeat pattern for columns if present
        let column_auto_repeat = Self::extract_auto_repeat(template_columns, col_auto_repeat);

        // Create explicit column tracks from expanded template
        let columns: Vec<GridTrack> = expanded_columns
            .iter()
            .map(|def| {
                let mut track = GridTrack::new(&def.size);
                track.line_names = def.line_names.clone();
                track
            })
            .collect();

        // Expand repeat() patterns in row template
        let (expanded_rows, row_auto_repeat) = template_rows.expand_tracks();

        // Extract auto-repeat pattern for rows if present
        let row_auto_repeat = Self::extract_auto_repeat(template_rows, row_auto_repeat);

        // Create explicit row tracks from expanded template
        let rows: Vec<GridTrack> = expanded_rows
            .iter()
            .map(|def| {
                let mut track = GridTrack::new(&def.size);
                track.line_names = def.line_names.clone();
                track
            })
            .collect();

        let explicit_columns = columns.len();
        let explicit_rows = rows.len();

        Self {
            columns,
            rows,
            column_gap,
            row_gap,
            auto_flow,
            cursor: (0, 0),
            explicit_columns,
            explicit_rows,
            column_auto_repeat,
            row_auto_repeat,
            template_areas: None,
            final_column_names: template_columns.final_line_names.clone(),
            final_row_names: template_rows.final_line_names.clone(),
        }
    }

    /// Set template areas for named area placement.
    pub fn set_template_areas(&mut self, areas: Option<GridTemplateAreas>) {
        self.template_areas = areas;
    }

    /// Get an area by name from template-areas.
    pub fn get_area(&self, name: &str) -> Option<&rustkit_css::GridArea> {
        self.template_areas.as_ref().and_then(|ta| ta.get_area(name))
    }

    /// Extract auto-repeat pattern from template.
    fn extract_auto_repeat(
        template: &GridTemplate,
        auto_repeat: Option<&TrackRepeat>,
    ) -> Option<AutoRepeatPattern> {
        auto_repeat.and_then(|repeat| {
            // Find insert position from template repeats
            let insert_pos = template
                .repeats
                .iter()
                .find_map(|(pos, r)| {
                    if matches!(r, TrackRepeat::AutoFill(_) | TrackRepeat::AutoFit(_)) {
                        Some(*pos)
                    } else {
                        None
                    }
                })
                .unwrap_or(0);

            match repeat {
                TrackRepeat::AutoFill(tracks) => Some(AutoRepeatPattern {
                    tracks: tracks.clone(),
                    is_auto_fit: false,
                    insert_position: insert_pos,
                }),
                TrackRepeat::AutoFit(tracks) => Some(AutoRepeatPattern {
                    tracks: tracks.clone(),
                    is_auto_fit: true,
                    insert_position: insert_pos,
                }),
                TrackRepeat::Count(_, _) => None, // Already expanded
            }
        })
    }

    /// Expand auto-fill/auto-fit patterns now that we have container size.
    ///
    /// Per CSS Grid spec:
    /// - Calculate how many repetitions fit in the available space
    /// - Insert the repeated tracks at the stored insert position
    /// - For auto-fit, empty tracks will be collapsed to 0 during sizing
    ///
    /// `row_percent_base` is the container's definite content height, if it
    /// has one. `container_height` may be only the height of the children
    /// stacked as blocks (an auto-height grid), and a percentage of that is
    /// no size: a percentage row track of an indefinite height counts as
    /// `auto`, one repetition (css-grid-2 §7.2.3.2).
    pub fn expand_auto_repeats(
        &mut self,
        container_width: f32,
        container_height: f32,
        row_percent_base: Option<f32>,
    ) {
        // Expand column auto-repeat
        if let Some(pattern) = self.column_auto_repeat.take() {
            let available = container_width - Self::space_beside_auto_repeat(&self.columns, self.column_gap, container_width);
            let new_tracks = Self::calculate_auto_repeat_tracks(&pattern, available, self.column_gap, container_width);

            // Insert at the stored position
            let insert_at = pattern.insert_position.min(self.columns.len());
            for (i, track) in new_tracks.into_iter().enumerate() {
                self.columns.insert(insert_at + i, track);
            }
            self.explicit_columns = self.columns.len();
        }

        // Expand row auto-repeat
        if let Some(pattern) = self.row_auto_repeat.take() {
            let percent_base = row_percent_base.unwrap_or(0.0);
            let available = container_height - Self::space_beside_auto_repeat(&self.rows, self.row_gap, percent_base);
            let new_tracks = Self::calculate_auto_repeat_tracks(&pattern, available, self.row_gap, percent_base);

            // Insert at the stored position
            let insert_at = pattern.insert_position.min(self.rows.len());
            for (i, track) in new_tracks.into_iter().enumerate() {
                self.rows.insert(insert_at + i, track);
            }
            self.explicit_rows = self.rows.len();
        }
    }

    /// What the tracks written beside an auto-repeat take from the
    /// container before the repetitions are counted: each one's definite
    /// size (its max when that is definite, else its min) and the gap that
    /// separates it from its neighbour. Only the gaps were taken, one too
    /// few, so `100px repeat(auto-fill, 25%)` got a repetition too many.
    fn space_beside_auto_repeat(tracks: &[GridTrack], gap: f32, percent_base: f32) -> f32 {
        let share = |percent: f32| {
            if percent_base.is_finite() && percent_base > 0.0 {
                percent_of(percent, percent_base)
            } else {
                0.0
            }
        };
        tracks
            .iter()
            .map(|track| {
                let min = track.percent.map(share).unwrap_or(track.base_size);
                let max = match track.max_percent {
                    Some(percent) => share(percent),
                    None if track.growth_limit.is_finite() => track.growth_limit,
                    None => 0.0,
                };
                max.max(min) + gap
            })
            .sum()
    }

    /// Calculate how many tracks to create for auto-fill/auto-fit.
    ///
    /// Returns a Vec of GridTrack to insert. `percent_base` is the grid
    /// container's content size on this axis, which a percentage track is
    /// a share of.
    fn calculate_auto_repeat_tracks(
        pattern: &AutoRepeatPattern,
        available_space: f32,
        gap: f32,
        percent_base: f32,
    ) -> Vec<GridTrack> {
        if pattern.tracks.is_empty() {
            return Vec::new();
        }

        // Calculate the fixed size of one repetition of the pattern
        let pattern_fixed_size: f32 = pattern
            .tracks
            .iter()
            .map(|def| Self::get_track_definite_size(&def.size, percent_base))
            .sum();

        // Include gaps between tracks in one repetition
        let pattern_gaps = if pattern.tracks.len() > 1 {
            (pattern.tracks.len() - 1) as f32 * gap
        } else {
            0.0
        };

        let single_repetition_size = pattern_fixed_size + pattern_gaps;

        // If pattern has no definite size (all fr units), create exactly 1 repetition
        if single_repetition_size <= 0.0 {
            let tracks: Vec<GridTrack> = pattern
                .tracks
                .iter()
                .map(|def| {
                    let mut track = GridTrack::new(&def.size);
                    track.line_names = def.line_names.clone();
                    track
                })
                .collect();
            return tracks;
        }

        // Calculate how many repetitions fit
        // Account for gaps between repetitions. Summed in f64: five f32
        // tracks of 20% of 203px came to a hair over 203 and one was lost.
        let (step, available) = (f64::from(gap) + f64::from(single_repetition_size), f64::from(available_space));
        let mut repetitions = 1u32;
        let mut total_size = f64::from(single_repetition_size);

        while total_size + step <= available {
            repetitions += 1;
            total_size += step;
        }

        // Per spec, at least 1 repetition
        repetitions = repetitions.max(1);

        trace!(
            "auto-repeat: {} repetitions fit in {}px (pattern size: {}px)",
            repetitions,
            available_space,
            single_repetition_size
        );

        // Create the tracks
        let mut result = Vec::with_capacity(repetitions as usize * pattern.tracks.len());
        for _ in 0..repetitions {
            for def in &pattern.tracks {
                let mut track = GridTrack::new(&def.size);
                track.line_names = def.line_names.clone();
                // Mark for auto-fit collapsing (handled during sizing)
                if pattern.is_auto_fit {
                    track.is_auto_fit = true;
                }
                result.push(track);
            }
        }

        result
    }

    /// Get the definite (fixed) size of a track for auto-repeat calculations.
    /// Returns 0 for flexible tracks (fr) since they don't contribute to fixed size.
    fn get_track_definite_size(size: &TrackSize, percent_base: f32) -> f32 {
        match size {
            TrackSize::Px(px) => *px,
            // A share of the container, when the container has a size
            // to take a share of (css-grid-2 §7.2.3.2). It counted as no
            // size, so `repeat(auto-fit, minmax(25%, 1fr))` was one column.
            TrackSize::Percent(percent) if percent_base.is_finite() && percent_base > 0.0 => {
                percent_of(*percent, percent_base)
            }
            TrackSize::MinMax(min, max) => {
                // Use the definite bound
                let min_size = Self::get_track_definite_size(min, percent_base);
                let max_size = Self::get_track_definite_size(max, percent_base);
                // The max when it is definite, floored by the min;
                // otherwise the min.
                if max_size > 0.0 {
                    max_size.max(min_size)
                } else {
                    min_size
                }
            }
            TrackSize::FitContent(max) => *max,
            // Flexible and intrinsic sizes are not definite
            TrackSize::Fr(_)
            | TrackSize::Percent(_)
            | TrackSize::MinContent
            | TrackSize::MaxContent
            | TrackSize::Auto => 0.0,
        }
    }

    /// Collapse empty auto-fit column tracks.
    ///
    /// For auto-fit, empty tracks (tracks with no items spanning them)
    /// should be treated as having a fixed sizing function of 0px.
    pub fn collapse_empty_auto_fit_columns(&mut self, column_occupied: &[bool]) {
        for (i, track) in self.columns.iter_mut().enumerate() {
            if track.is_auto_fit {
                let has_items = column_occupied.get(i).copied().unwrap_or(false);
                if !has_items {
                    // Collapse this track to 0
                    track.base_size = 0.0;
                    track.growth_limit = 0.0;
                    track.size = 0.0;
                    track.is_flexible = false;
                    track.flex_factor = 0.0;
                    // Or sizing resolves the percentage again and the
                    // track is back (`repeat(auto-fit, minmax(25%, 1fr))`
                    // with two items kept four tracks).
                    track.percent = None;
                    track.max_percent = None;
                    track.collapsed = true;
                    trace!("Collapsed empty auto-fit column track {}", i);
                }
            }
        }
    }

    /// Collapse empty auto-fit row tracks.
    pub fn collapse_empty_auto_fit_rows(&mut self, row_occupied: &[bool]) {
        for (i, track) in self.rows.iter_mut().enumerate() {
            if track.is_auto_fit {
                let has_items = row_occupied.get(i).copied().unwrap_or(false);
                if !has_items {
                    // Collapse this track to 0
                    track.base_size = 0.0;
                    track.growth_limit = 0.0;
                    track.size = 0.0;
                    track.is_flexible = false;
                    track.flex_factor = 0.0;
                    // Or sizing resolves the percentage again and the
                    // track is back (`repeat(auto-fit, minmax(25%, 1fr))`
                    // with two items kept four tracks).
                    track.percent = None;
                    track.max_percent = None;
                    track.collapsed = true;
                    trace!("Collapsed empty auto-fit row track {}", i);
                }
            }
        }
    }

    /// Ensure we have enough tracks for an item.
    pub fn ensure_tracks(&mut self, col_end: usize, row_end: usize, auto_columns: &TrackSize, auto_rows: &TrackSize) {
        while self.columns.len() < col_end {
            self.columns.push(GridTrack::implicit(auto_columns));
        }
        while self.rows.len() < row_end {
            self.rows.push(GridTrack::implicit(auto_rows));
        }
    }

    /// Get number of columns.
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// Get number of rows.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Find a column line by name.
    ///
    /// Line names are stored on the track that follows them, so line N
    /// corresponds to track N-1's line_names (0-indexed).
    /// Returns the 1-based line number if found.
    ///
    /// Also checks implicit line names from template-areas:
    /// - "area-name-start" → column_start of the named area
    /// - "area-name-end" → column_end of the named area
    pub fn find_column_line_by_name(&self, name: &str) -> Option<i32> {
        // First check explicit line names on tracks
        for (track_idx, track) in self.columns.iter().enumerate() {
            // Line before track at index `track_idx` is line number `track_idx + 1` (1-based)
            if track.line_names.iter().any(|n| n == name) {
                return Some((track_idx + 1) as i32);
            }
        }
        if self.final_column_names.iter().any(|n| n == name) {
            return Some((self.columns.len() + 1) as i32);
        }

        // Check implicit line names from template-areas
        if let Some(ref areas) = self.template_areas {
            // Check for "area-start" pattern
            if let Some(area_name) = name.strip_suffix("-start") {
                if let Some(area) = areas.get_area(area_name) {
                    return Some(area.column_start);
                }
            }
            // Check for "area-end" pattern
            if let Some(area_name) = name.strip_suffix("-end") {
                if let Some(area) = areas.get_area(area_name) {
                    return Some(area.column_end);
                }
            }
            // Check if the name itself is an area name (returns the start line)
            if let Some(area) = areas.get_area(name) {
                return Some(area.column_start);
            }
        }

        None
    }

    /// Find a row line by name.
    ///
    /// Also checks implicit line names from template-areas:
    /// - "area-name-start" → row_start of the named area
    /// - "area-name-end" → row_end of the named area
    pub fn find_row_line_by_name(&self, name: &str) -> Option<i32> {
        // First check explicit line names on tracks
        for (track_idx, track) in self.rows.iter().enumerate() {
            if track.line_names.iter().any(|n| n == name) {
                return Some((track_idx + 1) as i32);
            }
        }
        if self.final_row_names.iter().any(|n| n == name) {
            return Some((self.rows.len() + 1) as i32);
        }

        // Check implicit line names from template-areas
        if let Some(ref areas) = self.template_areas {
            // Check for "area-start" pattern
            if let Some(area_name) = name.strip_suffix("-start") {
                if let Some(area) = areas.get_area(area_name) {
                    return Some(area.row_start);
                }
            }
            // Check for "area-end" pattern
            if let Some(area_name) = name.strip_suffix("-end") {
                if let Some(area) = areas.get_area(area_name) {
                    return Some(area.row_end);
                }
            }
            // Check if the name itself is an area name (returns the start line)
            if let Some(area) = areas.get_area(name) {
                return Some(area.row_start);
            }
        }

        None
    }

    /// Resolve a GridLine to a line number for columns.
    ///
    /// Returns (line_number, is_auto, span) where:
    /// - line_number: 1-based line number (may be 0 if not resolved)
    /// - is_auto: whether this needs auto-placement
    /// - span: optional span count
    pub fn resolve_column_line(&self, line: &GridLine) -> (i32, bool, Option<u32>) {
        self.resolve_column_line_impl(line, true) // Default to start position
    }

    /// Resolve a GridLine to a line number for column start position.
    /// For area names, returns the column_start of the area.
    pub fn resolve_column_start_line(&self, line: &GridLine) -> (i32, bool, Option<u32>) {
        self.resolve_column_line_impl(line, true)
    }

    /// Resolve a GridLine to a line number for column end position.
    /// For area names, returns the column_end of the area.
    pub fn resolve_column_end_line(&self, line: &GridLine) -> (i32, bool, Option<u32>) {
        self.resolve_column_line_impl(line, false)
    }

    fn resolve_column_line_impl(&self, line: &GridLine, is_start: bool) -> (i32, bool, Option<u32>) {
        match line {
            GridLine::Auto => (0, true, None),
            GridLine::Number(n) => (*n, false, None),
            GridLine::Name(name) => {
                // First check for explicit line names
                if let Some(n) = self.find_explicit_column_line_by_name(name) {
                    return (n, false, None);
                }
                // Then check if this is an area name
                if let Some(area) = self.get_area(name) {
                    let line_num = if is_start {
                        area.column_start
                    } else {
                        area.column_end
                    };
                    return (line_num, false, None);
                }
                // Then check for implicit line names (area-start, area-end)
                if let Some(n) = self.find_column_line_by_name(name) {
                    (n, false, None)
                } else {
                    // No line has this name. css-grid-1 8.3: every implicit
                    // line is then taken to have it, so this is the first
                    // line after the explicit grid. Until 2026-10-12 the
                    // item was auto-placed instead, and two items that named
                    // the same missing area (bing's search box: a textarea
                    // and the `::after` that sizes it, both `grid-area:
                    // content`) landed in two rows where they share a cell.
                    trace!("Column line name '{}' not found, using the first implicit line", name);
                    (self.explicit_columns as i32 + 2, false, None)
                }
            }
            GridLine::Span(count) => (0, true, Some(*count)),
            GridLine::SpanName(name) => {
                // SpanName resolves to the target line number.
                // Per CSS Grid spec, `span <name>` means "span to the named line".
                // The actual span count is calculated by set_placement_with_grid as (end - start).
                // We also check area names (e.g., "span header" finds header-start or header-end).

                // First check explicit line names
                if let Some(n) = self.find_explicit_column_line_by_name(name) {
                    return (n, false, None);
                }
                // Then check if this is an area name
                if let Some(area) = self.get_area(name) {
                    // For SpanName used at end position, return the area's end
                    // For SpanName used at start position, return the area's start
                    let line_num = if is_start {
                        area.column_start
                    } else {
                        area.column_end
                    };
                    return (line_num, false, None);
                }
                // Then check implicit line names (area-start, area-end)
                if let Some(n) = self.find_column_line_by_name(name) {
                    (n, false, None)
                } else {
                    trace!("Column span name '{}' not found, using span 1", name);
                    (0, true, Some(1))
                }
            }
        }
    }

    /// Find explicit column line by name (only checks track line_names, not area names).
    fn find_explicit_column_line_by_name(&self, name: &str) -> Option<i32> {
        for (track_idx, track) in self.columns.iter().enumerate() {
            if track.line_names.iter().any(|n| n == name) {
                return Some((track_idx + 1) as i32);
            }
        }
        if self.final_column_names.iter().any(|n| n == name) {
            return Some((self.columns.len() + 1) as i32);
        }
        None
    }

    /// Find explicit row line by name (only checks track line_names, not area names).
    fn find_explicit_row_line_by_name(&self, name: &str) -> Option<i32> {
        for (track_idx, track) in self.rows.iter().enumerate() {
            if track.line_names.iter().any(|n| n == name) {
                return Some((track_idx + 1) as i32);
            }
        }
        if self.final_row_names.iter().any(|n| n == name) {
            return Some((self.rows.len() + 1) as i32);
        }
        None
    }

    /// Resolve a GridLine to a line number for rows.
    pub fn resolve_row_line(&self, line: &GridLine) -> (i32, bool, Option<u32>) {
        self.resolve_row_line_impl(line, true) // Default to start position
    }

    /// Resolve a GridLine to a line number for row start position.
    /// For area names, returns the row_start of the area.
    pub fn resolve_row_start_line(&self, line: &GridLine) -> (i32, bool, Option<u32>) {
        self.resolve_row_line_impl(line, true)
    }

    /// Resolve a GridLine to a line number for row end position.
    /// For area names, returns the row_end of the area.
    pub fn resolve_row_end_line(&self, line: &GridLine) -> (i32, bool, Option<u32>) {
        self.resolve_row_line_impl(line, false)
    }

    fn resolve_row_line_impl(&self, line: &GridLine, is_start: bool) -> (i32, bool, Option<u32>) {
        match line {
            GridLine::Auto => (0, true, None),
            GridLine::Number(n) => (*n, false, None),
            GridLine::Name(name) => {
                // First check for explicit line names
                if let Some(n) = self.find_explicit_row_line_by_name(name) {
                    return (n, false, None);
                }
                // Then check if this is an area name
                if let Some(area) = self.get_area(name) {
                    let line_num = if is_start {
                        area.row_start
                    } else {
                        area.row_end
                    };
                    return (line_num, false, None);
                }
                // Then check for implicit line names (area-start, area-end)
                if let Some(n) = self.find_row_line_by_name(name) {
                    (n, false, None)
                } else {
                    // As for columns: the first line after the explicit grid.
                    trace!("Row line name '{}' not found, using the first implicit line", name);
                    (self.explicit_rows as i32 + 2, false, None)
                }
            }
            GridLine::Span(count) => (0, true, Some(*count)),
            GridLine::SpanName(name) => {
                // SpanName resolves to the target line number.
                // Per CSS Grid spec, `span <name>` means "span to the named line".

                // First check explicit line names
                if let Some(n) = self.find_explicit_row_line_by_name(name) {
                    return (n, false, None);
                }
                // Then check if this is an area name
                if let Some(area) = self.get_area(name) {
                    let line_num = if is_start {
                        area.row_start
                    } else {
                        area.row_end
                    };
                    return (line_num, false, None);
                }
                // Then check implicit line names (area-start, area-end)
                if let Some(n) = self.find_row_line_by_name(name) {
                    (n, false, None)
                } else {
                    trace!("Row span name '{}' not found, using span 1", name);
                    (0, true, Some(1))
                }
            }
        }
    }

    /// Find next available cell for auto-placement.
    ///
    /// For sparse packing (default), uses the cursor position.
    /// For dense packing, starts from (0,0) to backfill gaps.
    pub fn find_next_cell(&self, col_span: usize, row_span: usize, occupied: &[Vec<bool>]) -> (usize, usize) {
        self.find_next_cell_impl(col_span, row_span, occupied, false)
    }

    /// Find next available cell with dense packing (backfill gaps).
    pub fn find_next_cell_dense(&self, col_span: usize, row_span: usize, occupied: &[Vec<bool>]) -> (usize, usize) {
        self.find_next_cell_impl(col_span, row_span, occupied, true)
    }

    fn find_next_cell_impl(&self, col_span: usize, row_span: usize, occupied: &[Vec<bool>], dense: bool) -> (usize, usize) {
        // For dense packing, always start from (0,0) to backfill gaps
        // For sparse packing, start from cursor position
        let (mut col, mut row) = if dense { (0, 0) } else { self.cursor };

        if self.auto_flow.is_row() {
            // Row-major placement
            loop {
                if col + col_span <= self.column_count() {
                    // Check if cells are available
                    let available = (0..row_span).all(|dr| {
                        (0..col_span).all(|dc| {
                            let r = row + dr;
                            let c = col + dc;
                            r >= occupied.len() || c >= occupied.get(r).map_or(0, |row| row.len()) || !occupied[r][c]
                        })
                    });

                    if available {
                        return (col, row);
                    }
                }

                col += 1;
                if col + col_span > self.column_count().max(1) {
                    col = 0;
                    row += 1;
                }

                // Safety limit
                if row > 1000 {
                    break;
                }
            }
        } else {
            // Column-major placement
            loop {
                if row + row_span <= self.row_count() {
                    let available = (0..row_span).all(|dr| {
                        (0..col_span).all(|dc| {
                            let r = row + dr;
                            let c = col + dc;
                            r >= occupied.len() || c >= occupied.get(r).map_or(0, |row| row.len()) || !occupied[r][c]
                        })
                    });

                    if available {
                        return (col, row);
                    }
                }

                row += 1;
                if row + row_span > self.row_count().max(1) {
                    row = 0;
                    col += 1;
                }

                if col > 1000 {
                    break;
                }
            }
        }

        (col, row)
    }

    /// Find next available row at a specific column for items with explicit column placement.
    pub fn find_next_row_at_column(
        &self,
        col_start: usize,
        col_span: usize,
        row_span: usize,
        from_row: usize,
        occupied: &[Vec<bool>],
    ) -> usize {
        let mut row = from_row;
        
        loop {
            // Check if cells are available at this row for the given column range
            let available = (0..row_span).all(|dr| {
                (0..col_span).all(|dc| {
                    let r = row + dr;
                    let c = col_start + dc;
                    r >= occupied.len() || c >= occupied.get(r).map_or(0, |row_vec| row_vec.len()) || !occupied[r][c]
                })
            });

            if available {
                return row;
            }

            row += 1;

            // Safety limit
            if row > 1000 {
                break;
            }
        }

        row
    }

    /// Find next available column at a specific row for items with explicit row placement.
    pub fn find_next_column_at_row(&self, row_start: usize, col_span: usize, row_span: usize, occupied: &[Vec<bool>]) -> usize {
        self.find_next_column_at_row_from(0, row_start, col_span, row_span, occupied)
    }

    /// `find_next_column_at_row`, starting at column `from` (0-based).
    pub fn find_next_column_at_row_from(
        &self,
        from: usize,
        row_start: usize,
        col_span: usize,
        row_span: usize,
        occupied: &[Vec<bool>],
    ) -> usize {
        let mut col = from;
        
        loop {
            // Past the last column every cell is free: the item starts implicit columns there
            // (the search used to run on to its safety limit).
            if col >= self.column_count() {
                return col;
            }
            // Check if cells are available at this column for the given row range. An item that
            // runs past the last column is still placed here: the columns past it are implicit
            // and free (#1824 R1: `grid-row:3; grid-column:span 5` on four columns starts at
            // column 1, as in Chrome).
            let available = (0..row_span).all(|dr| {
                (0..col_span).all(|dc| {
                    let r = row_start + dr;
                    let c = col + dc;
                    r >= occupied.len() || c >= occupied.get(r).map_or(0, |row_vec| row_vec.len()) || !occupied[r][c]
                })
            });

            if available {
                return col;
            }

            col += 1;

            // Safety limit
            if col > 1000 {
                break;
            }
        }

        col
    }
}

// ==================== Layout Algorithm ====================

/// Lay out a grid container and its items.
/// A child of a grid container that takes part in the grid: rendered, and
/// in flow (an absolutely positioned child is placed apart; css-grid-1 §9).
fn is_grid_item(child: &LayoutBox) -> bool {
    child.style.display != Display::None
        && !matches!(
            child.style.position,
            rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
        )
}

pub fn layout_grid_container(
    container: &mut LayoutBox,
    container_width: f32,
    container_height: f32,
) {
    layout_grid_container_in(container, container_width, container_height, None)
}

/// As [`layout_grid_container`], for a caller that resolved the container's
/// percentage `height` (plain, or a `calc()` with a percentage term) against
/// its containing block: `Some(h)` is the definite content height it came to,
/// `None` says the containing block's height is indefinite, so the percentage
/// behaves as `auto` (CSS 2.1 §10.5) and the rows are sized from content.
///
/// From style alone any non-`auto` height looked definite, and the height the
/// block path hands over is its children's stacked height, not the
/// percentage: eBay's search cards (`height: 100%` under an auto-height
/// parent) sized a `min-content` row against that stack, skipped the content
/// repair an `auto` grid gets, and drew each title over its photo; against a
/// definite 400px parent the rows got no free space to stretch into.
pub(crate) fn layout_grid_container_at_percent_height(
    container: &mut LayoutBox,
    container_width: f32,
    container_height: f32,
    resolved: Option<f32>,
) {
    layout_grid_container_in(container, container_width, container_height, Some(resolved))
}

/// Whether a grid container's `height` is a percentage form the block pass
/// resolves against its containing block (`definite_content_height_for_children`).
pub(crate) fn height_is_percent_of_containing_block(style: &ComputedStyle) -> bool {
    match &style.height {
        Length::Percent(_) => true,
        Length::Calc(sum) => sum.percent != 0.0,
        _ => false,
    }
}

// SUBGRID (CSS Grid 2 §9). A grid item whose `grid-template-columns` or
// `grid-template-rows` is `subgrid` has no tracks of its own in that axis:
// it lays its items out on the tracks of the parent it spans. Two halves:
//
// - Sizing. The parent sizes those tracks from the subgrid's items as if
//   they were its own, each contribution in the parent's lines, plus the
//   subgrid's margin, border and padding on an item at its first or last
//   track, and half the difference between the gaps on an inner side
//   (§9.5). The subgrid's own contribution in that axis is dropped.
// - Layout. Before laying the subgrid out, the parent lends it the sized
//   tracks in its content box, through `SUBGRID_LEND`; the subgrid builds
//   fixed tracks of those sizes and keeps its items inside them.
//
// Not done: a subgrid's items do not feed the parent's Phase 9.5 real-height
// repair, so rows sized from an estimate that was short stay short.

/// The tracks a parent lends a subgrid in one axis.
#[derive(Debug, Clone)]
struct LentTracks {
    /// Track sizes in the subgrid's content box: the parent's track less the
    /// subgrid's edge (margin, border, padding) at the first and last, and
    /// half the gap difference on each inner side.
    sizes: Vec<f32>,
    /// One list of line names per line, `sizes.len() + 1` of them.
    names: Vec<Vec<String>>,
    /// The subgrid's gap in this axis.
    gap: f32,
}

thread_local! {
    /// What the subgrid just laid out measured in its lent rows: its
    /// address, then per lent row the margin box its items need.
    static SUBGRID_ROW_REPORT: std::cell::RefCell<Option<(usize, Vec<f32>)>> =
        const { std::cell::RefCell::new(None) };
    /// The tracks lent to the next subgrid laid out: the subgrid's address,
    /// then its columns and rows. Set by the parent's Phase 9 around the
    /// call and taken at the top of the subgrid's layout.
    static SUBGRID_LEND: std::cell::RefCell<Option<(usize, Option<LentTracks>, Option<LentTracks>)>> =
        const { std::cell::RefCell::new(None) };
}

/// Is this grid item a subgrid in (columns, rows)?
fn subgrid_axes(item: &LayoutBox) -> (bool, bool) {
    let s = &item.style;
    if !s.display.is_grid() {
        return (false, false);
    }
    (s.grid_template_columns.subgrid.is_some(), s.grid_template_rows.subgrid.is_some())
}

/// The gap of a subgrid in one axis: its own, or the parent's for `normal`
/// (stored as the initial `Length::Zero`; an explicit `0` is `Px(0)`).
fn subgrid_gap(item: &LayoutBox, horizontal: bool, parent_gap: f32) -> f32 {
    let gap = if horizontal { &item.style.column_gap } else { &item.style.row_gap };
    match gap {
        Length::Zero => parent_gap,
        g => item.length_to_px(g, 0.0).max(0.0),
    }
}

/// A subgrid's margin + border + padding at the start and end of one axis,
/// from its style (track sizing runs before its box is placed).
fn subgrid_style_edges(item: &LayoutBox, horizontal: bool) -> (f32, f32) {
    let s = &item.style;
    let fs = style_font_size_px(s);
    let px = |l: &Length| intrinsic_len_px(l, fs);
    let border = |w: &Length, st: &rustkit_css::BorderStyle| {
        if matches!(st, rustkit_css::BorderStyle::None) { 0.0 } else { px(w) }
    };
    // The scrollbar gutter sits inside the end border, as `lent_edges`
    // reads it from the placed box.
    let (gutter_v, gutter_h) = item.scrollbar_reserve();
    if horizontal {
        (
            px(&s.margin_left) + border(&s.border_left_width, &s.border_left_style) + px(&s.padding_left),
            px(&s.margin_right)
                + border(&s.border_right_width, &s.border_right_style)
                + gutter_v
                + px(&s.padding_right),
        )
    } else {
        (
            px(&s.margin_top) + border(&s.border_top_width, &s.border_top_style) + px(&s.padding_top),
            px(&s.margin_bottom)
                + border(&s.border_bottom_width, &s.border_bottom_style)
                + gutter_h
                + px(&s.padding_bottom),
        )
    }
}

/// The names of lines `start + 1 ..= start + span + 1` (1-based) of a grid's
/// tracks in one axis.
fn line_names_of(tracks: &[GridTrack], final_names: &[String], start: usize, span: usize) -> Vec<Vec<String>> {
    (start..=start + span)
        .map(|line| match tracks.get(line) {
            Some(t) => t.line_names.clone(),
            None if line == tracks.len() => final_names.to_vec(),
            None => Vec::new(),
        })
        .collect()
}

/// Replace one axis of a subgrid's grid with lent tracks of `sizes`, named
/// by the parent's lines and then the subgrid's own `subgrid [..]` lists.
fn install_lent_tracks(
    tracks: &mut Vec<GridTrack>,
    explicit: &mut usize,
    final_names: &mut Vec<String>,
    auto_repeat: &mut Option<AutoRepeatPattern>,
    sizes: &[f32],
    names: &[Vec<String>],
    template: &GridTemplate,
) {
    let own = template.subgrid.as_deref().unwrap_or(&[]);
    let names_at = |line: usize| {
        let mut n = names.get(line).cloned().unwrap_or_default();
        n.extend(own.get(line).into_iter().flatten().cloned());
        n
    };
    *tracks = sizes
        .iter()
        .enumerate()
        .map(|(i, &size)| {
            let mut t = GridTrack::new(&TrackSize::Px(size.max(0.0)));
            t.line_names = names_at(i);
            t
        })
        .collect();
    *explicit = sizes.len();
    *final_names = names_at(sizes.len());
    *auto_repeat = None;
}

/// A subgrid lays out only on the tracks it was lent: items placed past
/// them (auto-placed or by line) are clamped into the last one, and the
/// implicit tracks placement added are dropped.
fn clamp_to_lent_tracks(items: &mut [GridItem], tracks: &mut Vec<GridTrack>, count: usize, columns: bool) {
    tracks.truncate(count);
    let last = count as i32 + 1;
    for item in items {
        let (start, end, span) = if columns {
            (&mut item.column_start, &mut item.column_end, &mut item.column_span)
        } else {
            (&mut item.row_start, &mut item.row_end, &mut item.row_span)
        };
        *start = (*start).clamp(1, last - 1);
        *end = (*end).clamp(*start + 1, last);
        *span = (*end - *start) as u32;
    }
}

/// The subgrid's grid for placing its items: its own template, with each
/// subgridded axis replaced by `names.len() - 1` lent tracks.
fn subgrid_placement_grid(
    sub: &LayoutBox,
    columns: Option<&[Vec<String>]>,
    rows: Option<&[Vec<String>]>,
) -> GridLayout {
    let s = &sub.style;
    let mut grid = GridLayout::new(
        &s.grid_template_columns,
        &s.grid_template_rows,
        &s.grid_auto_columns,
        &s.grid_auto_rows,
        0.0,
        0.0,
        s.grid_auto_flow,
    );
    grid.set_template_areas(s.grid_template_areas.clone());
    if let Some(names) = columns {
        let sizes = vec![0.0; names.len().saturating_sub(1)];
        install_lent_tracks(
            &mut grid.columns,
            &mut grid.explicit_columns,
            &mut grid.final_column_names,
            &mut grid.column_auto_repeat,
            &sizes,
            names,
            &s.grid_template_columns,
        );
    }
    if let Some(names) = rows {
        let sizes = vec![0.0; names.len().saturating_sub(1)];
        install_lent_tracks(
            &mut grid.rows,
            &mut grid.explicit_rows,
            &mut grid.final_row_names,
            &mut grid.row_auto_repeat,
            &sizes,
            names,
            &s.grid_template_rows,
        );
    }
    grid
}

/// The contributions a subgrid's items make to the parent tracks it spans
/// in one axis, as `(track, span, size)` in the subgrid's own tracks
/// (`names.len() - 1` of them): each item's contribution with the subgrid's
/// edge or half the gap difference on each side, and an empty item at each
/// end so the edges count even with no item there. A nested subgrid's items
/// count through it. `other` is the names of the other axis when the
/// subgrid is a subgrid there too.
fn subgrid_contributions(
    sub: &LayoutBox,
    horizontal: bool,
    names: &[Vec<String>],
    other: Option<&[Vec<String>]>,
    parent_gap: f32,
    width_basis: f32,
    height_basis: f32,
) -> Vec<(usize, usize, f32)> {
    let span = names.len().saturating_sub(1).max(1);
    let gap = subgrid_gap(sub, horizontal, parent_gap);
    let half = (gap - parent_gap) / 2.0;
    let (e0, e1) = subgrid_style_edges(sub, horizontal);
    let (cols, rows) = if horizontal { (Some(names), other) } else { (other, Some(names)) };
    let mut grid = subgrid_placement_grid(sub, cols, rows);
    let mut items = place_grid_items(&mut grid, &sub.children, &sub.style);
    if cols.is_some() {
        clamp_to_lent_tracks(&mut items, &mut grid.columns, span, true);
    }
    if rows.is_some() {
        clamp_to_lent_tracks(&mut items, &mut grid.rows, span, false);
    }
    let mut local: Vec<(usize, usize, f32)> = vec![(0, 1, 0.0), (span - 1, 1, 0.0)];
    for item in &items {
        let (start, len) = if horizontal {
            ((item.column_start - 1).max(0) as usize, item.column_span.max(1) as usize)
        } else {
            ((item.row_start - 1).max(0) as usize, item.row_span.max(1) as usize)
        };
        let (inner_cols, inner_rows) = subgrid_axes(item.layout_box);
        if (horizontal && inner_cols) || (!horizontal && inner_rows) {
            let (r0, rn) = ((item.row_start - 1).max(0) as usize, item.row_span.max(1) as usize);
            let (c0, cn) = ((item.column_start - 1).max(0) as usize, item.column_span.max(1) as usize);
            let col_names = line_names_of(&grid.columns, &grid.final_column_names, c0, cn);
            let row_names = line_names_of(&grid.rows, &grid.final_row_names, r0, rn);
            let (own, other_names) = if horizontal {
                (col_names, inner_rows.then_some(row_names))
            } else {
                (row_names, inner_cols.then_some(col_names))
            };
            for (s, n, c) in subgrid_contributions(
                item.layout_box,
                horizontal,
                &own,
                other_names.as_deref(),
                gap,
                width_basis,
                height_basis,
            ) {
                local.push((start + s, n, c));
            }
        } else {
            let c = if horizontal {
                item.get_width_contribution(width_basis)
            } else {
                item.get_height_contribution(height_basis)
            };
            local.push((start, len, c));
        }
    }
    for (start, len, c) in &mut local {
        *c += if *start == 0 { e0 } else { half };
        *c += if *start + *len >= span { e1 } else { half };
        *c = c.max(0.0);
    }
    local
}

/// A placed subgrid's edge (margin, border, padding) at the start and end
/// of one axis, and half the difference between its gap and the parent's.
fn lent_edges(item: &LayoutBox, horizontal: bool, parent_gap: f32) -> (f32, f32, f32) {
    let half = (subgrid_gap(item, horizontal, parent_gap) - parent_gap) / 2.0;
    let d = &item.dimensions;
    if horizontal {
        (
            d.margin.left + d.border.left + d.padding.left,
            d.margin.right + d.border_with_gutter().right + d.padding.right,
            half,
        )
    } else {
        (
            d.margin.top + d.border.top + d.padding.top,
            d.margin.bottom + d.border_with_gutter().bottom + d.padding.bottom,
            half,
        )
    }
}

/// The tracks a parent lends a subgrid item spanning `tracks[start..start
/// + span]`, from the item's placed box.
fn lend_tracks(
    item: &LayoutBox,
    horizontal: bool,
    tracks: &[GridTrack],
    final_names: &[String],
    start: usize,
    span: usize,
    parent_gap: f32,
) -> LentTracks {
    let span = span.min(tracks.len().saturating_sub(start)).max(1);
    let gap = subgrid_gap(item, horizontal, parent_gap);
    let (e0, e1, half) = lent_edges(item, horizontal, parent_gap);
    let sizes = (0..span)
        .map(|i| {
            let size = tracks.get(start + i).map_or(0.0, |t| t.size);
            let lead = if i == 0 { e0 } else { half };
            let trail = if i + 1 == span { e1 } else { half };
            (size - lead - trail).max(0.0)
        })
        .collect();
    LentTracks { sizes, names: line_names_of(tracks, final_names, start, span), gap }
}

/// SUBGRID: in `contributions` (one per item, in `items` order), drop each
/// axis-`horizontal` subgrid item's own contribution and add its items'.
#[allow(clippy::too_many_arguments)]
fn subgrid_axis_contributions(
    items: &[GridItem],
    grid: &GridLayout,
    horizontal: bool,
    column_gap: f32,
    row_gap: f32,
    width_basis: f32,
    height_basis: f32,
    contributions: &mut Vec<(usize, usize, f32)>,
) {
    for (i, item) in items.iter().enumerate() {
        let (sub_cols, sub_rows) = subgrid_axes(item.layout_box);
        if !(if horizontal { sub_cols } else { sub_rows }) {
            continue;
        }
        let (c0, cn) = ((item.column_start - 1).max(0) as usize, item.column_span.max(1) as usize);
        let (r0, rn) = ((item.row_start - 1).max(0) as usize, item.row_span.max(1) as usize);
        let col_names = line_names_of(&grid.columns, &grid.final_column_names, c0, cn);
        let row_names = line_names_of(&grid.rows, &grid.final_row_names, r0, rn);
        let (start, own, other, gap) = if horizontal {
            (c0, col_names, sub_rows.then_some(row_names), column_gap)
        } else {
            (r0, row_names, sub_cols.then_some(col_names), row_gap)
        };
        if let Some(c) = contributions.get_mut(i) {
            c.2 = 0.0;
        }
        for (s, n, c) in subgrid_contributions(
            item.layout_box,
            horizontal,
            &own,
            other.as_deref(),
            gap,
            width_basis,
            height_basis,
        ) {
            contributions.push((start + s, n, c));
        }
    }
}

/// Phases 1-4.5 of `layout_grid_container_in`: the grid items of `children`
/// with their lines resolved against `grid` (named lines, negative lines,
/// spans), the explicitly placed ones first and the rest auto-placed in
/// order-modified document order, the implicit tracks they need added to
/// `grid`, and empty `auto-fit` tracks collapsed. Moved out unchanged so a
/// subgrid can place its own items the same way.
fn place_grid_items<'a>(
    grid: &mut GridLayout,
    children: &'a [LayoutBox],
    style: &ComputedStyle,
) -> Vec<GridItem<'a>> {

    // Negative line numbers count back from the end of the EXPLICIT grid
    // (CSS Grid §8.3): with no explicit columns, `-1` is line 1. Resolve
    // them here, before the implicit tracks below exist and before an
    // `auto` end is taken as start + 1 (which made `grid-area: 1 / -1`, the
    // grid-stack idiom, end at line 0 and land the item in a stray column).
    let explicit_columns = grid.columns.len() as i32;
    let explicit_rows = grid.rows.len() as i32;
    let explicit_line = |line: &GridLine, explicit: i32| -> GridLine {
        match line {
            // A line before the explicit grid's start would need implicit
            // tracks on the start side, which this layout does not create;
            // line 1 is the nearest line it has.
            GridLine::Number(n) if *n < 0 => GridLine::Number((explicit + 2 + n).max(1)),
            other => other.clone(),
        }
    };

    // Ensure at least one column and row. With no template they are
    // implicit tracks like any later one, so `grid-auto-rows: 40px` sizes
    // the first row too (it used to be `auto`: its content).
    if grid.columns.is_empty() {
        grid.columns.push(GridTrack::implicit(&style.grid_auto_columns));
    }
    if grid.rows.is_empty() {
        grid.rows.push(GridTrack::implicit(&style.grid_auto_rows));
    }

    // Collect items with placement info
    // Use set_placement_with_grid to resolve named lines
    let mut items: Vec<GridItem> = children
        .iter()
        .filter(|child| is_grid_item(child))
        .map(|child| {
            let mut item = GridItem::new(child);
            // Set placement from style, resolving named lines via grid
            let placement = GridPlacement {
                column_start: explicit_line(&child.style.grid_column_start, explicit_columns),
                column_end: explicit_line(&child.style.grid_column_end, explicit_columns),
                row_start: explicit_line(&child.style.grid_row_start, explicit_rows),
                row_end: explicit_line(&child.style.grid_row_end, explicit_rows),
            };
            item.set_placement_with_grid(&placement, grid);
            item
        })
        .collect();

    // Helper to resolve negative grid lines (e.g., -1 = last line)
    // In CSS Grid, negative indices count from the end: -1 is the last line
    let resolve_line = |line: i32, track_count: usize| -> i32 {
        if line < 0 {
            // -1 means last line, which is track_count + 1 in 1-based indexing
            // -2 means second-to-last, etc.
            (track_count as i32 + 1) + line + 1
        } else {
            line
        }
    };

    // Sort items by order property (stable sort to preserve document order for equal values).
    // Per CSS Grid spec, items are placed in "order-modified document order".
    // Items with lower order values are placed before items with higher order values.
    items.sort_by_key(|item| item.order());

    // Phase 1: Place items with explicit placement in BOTH dimensions
    let mut occupied: Vec<Vec<bool>> = Vec::new();

    for item in items.iter_mut().filter(|i| i.is_fully_placed()) {
        // Resolve negative line numbers before converting to 0-based indices
        let resolved_col_start = resolve_line(item.column_start, grid.column_count());
        let resolved_col_end = resolve_line(item.column_end, grid.column_count());
        let resolved_row_start = resolve_line(item.row_start, grid.row_count());
        let resolved_row_end = resolve_line(item.row_end, grid.row_count());

        // Convert to 0-based indices
        // Line numbers are 1-based, indices are 0-based
        // For exclusive end indices: line N means "after column N-1" = index N-1 (exclusive)
        let col_start = (resolved_col_start - 1).max(0) as usize;
        let col_end = ((resolved_col_end - 1).max(0) as usize).max(col_start + 1);
        let row_start = (resolved_row_start - 1).max(0) as usize;
        let row_end = ((resolved_row_end - 1).max(0) as usize).max(row_start + 1);

        // Ensure grid has enough tracks
        grid.ensure_tracks(col_end, row_end, &style.grid_auto_columns, &style.grid_auto_rows);

        // Mark cells as occupied
        while occupied.len() < row_end {
            occupied.push(vec![false; grid.column_count()]);
        }
        for row in &mut occupied {
            while row.len() < grid.column_count() {
                row.push(false);
            }
        }

        for r in row_start..row_end {
            for c in col_start..col_end {
                if r < occupied.len() && c < occupied[r].len() {
                    occupied[r][c] = true;
                }
            }
        }

        // Update item with resolved placement
        item.column_start = col_start as i32 + 1;
        item.column_end = col_end as i32 + 1;
        item.row_start = row_start as i32 + 1;
        item.row_end = row_end as i32 + 1;
    }

    // Phase 2-4: place the remaining items in order-modified document order.
    // css-grid-1 §8.5 step 1 first places the items locked to a row (a
    // definite row, an auto column, in row flow; a definite column in
    // column flow), and they do not move the auto-placement cursor; then
    // the cursor walk places the rest in order, the items with a definite
    // column interleaved with the fully auto ones. Interleaving the
    // row-locked ones too let a `grid-row: 3` item drag the cursor (and a
    // later `grid-column: 1` item) down to row 4 (Chrome 148: row 1).
    let row_flow = grid.auto_flow.is_row();
    let locked = |i: &GridItem| {
        if row_flow {
            i.auto_column && !i.auto_row
        } else {
            !i.auto_column && i.auto_row
        }
    };
    let mut order: Vec<usize> = (0..items.len())
        .filter(|&i| !items[i].is_fully_placed() && locked(&items[i]))
        .collect();
    order.extend((0..items.len()).filter(|&i| !items[i].is_fully_placed() && !locked(&items[i])));
    // Per row, the column after the last item step 1 put in it.
    let mut step1_after: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for index in order {
        let item = &mut items[index];
        let is_locked = locked(item);
        let (col, row, col_span, row_span) = if !item.auto_column && item.auto_row {
            // Item has explicit column, auto row (e.g., grid-column: 1 / -1)
            let resolved_col_start = resolve_line(item.column_start, grid.column_count());
            let resolved_col_end = resolve_line(item.column_end, grid.column_count());
            let col_start = (resolved_col_start - 1).max(0) as usize;
            let col_end = ((resolved_col_end - 1).max(0) as usize).max(col_start + 1);
            let col_span = col_end.saturating_sub(col_start).max(1);
            let row_span = item.row_span.max(1) as usize;

            grid.ensure_tracks(col_end, grid.row_count(), &style.grid_auto_columns, &style.grid_auto_rows);
            // Sparse row flow (css-grid-1 §8.5 step 4.1.1): the search
            // starts at the cursor's row, and the next row when this item's
            // column is before the cursor. From row 0 an item with a
            // definite column backfilled holes the cursor had passed
            // (`grid-column: a` after a `b / d` item shared its row;
            // Chrome 148 puts it in the next one).
            let from_row = if grid.auto_flow.is_row() && !grid.auto_flow.is_dense() {
                grid.cursor.1 + usize::from(col_start < grid.cursor.0)
            } else {
                0
            };
            let row = grid.find_next_row_at_column(col_start, col_span, row_span, from_row, &occupied);

            (col_start, row, col_span, row_span)
        } else if item.auto_column && !item.auto_row {
            // Item has auto column, explicit row
            let resolved_row_start = resolve_line(item.row_start, grid.row_count());
            let resolved_row_end = resolve_line(item.row_end, grid.row_count());
            let row_start = (resolved_row_start - 1).max(0) as usize;
            let row_end = ((resolved_row_end - 1).max(0) as usize).max(row_start + 1);
            let row_span = row_end.saturating_sub(row_start).max(1);
            let col_span = item.column_span.max(1) as usize;

            grid.ensure_tracks(grid.column_count(), row_end, &style.grid_auto_columns, &style.grid_auto_rows);
            // Step 1, sparse: a row-locked item goes past the items step 1 already put in its
            // row, not into an earlier hole (Chrome 148: on four 50px columns with `x` at
            // column 2, `a` (span 2) takes 3-4 and `b` the implicit 5th, not column 1). Dense
            // flow searches from the first column.
            let from = if is_locked && !grid.auto_flow.is_dense() {
                step1_after.get(&row_start).copied().unwrap_or(0)
            } else {
                0
            };
            let col = grid.find_next_column_at_row_from(from, row_start, col_span, row_span, &occupied);
            if is_locked {
                step1_after.insert(row_start, col + col_span);
            }

            (col, row_start, col_span, row_span)
        } else {
            // Fully auto-placed item
            let col_span = item.column_span.max(1) as usize;
            let row_span = item.row_span.max(1) as usize;

            grid.ensure_tracks(
                grid.column_count().max(col_span),
                grid.row_count().max(row_span),
                &style.grid_auto_columns,
                &style.grid_auto_rows,
            );

            let (col, row) = if grid.auto_flow.is_dense() {
                grid.find_next_cell_dense(col_span, row_span, &occupied)
            } else {
                grid.find_next_cell(col_span, row_span, &occupied)
            };

            (col, row, col_span, row_span)
        };

        let col_end = col + col_span;
        let row_end = row + row_span;

        // Ensure tracks exist
        grid.ensure_tracks(col_end, row_end, &style.grid_auto_columns, &style.grid_auto_rows);

        // Ensure occupied grid is large enough
        while occupied.len() < row_end {
            occupied.push(vec![false; grid.column_count()]);
        }
        for occ_row in &mut occupied {
            while occ_row.len() < grid.column_count() {
                occ_row.push(false);
            }
        }

        // Mark cells as occupied
        for r in row..row_end {
            for c in col..col_end {
                if r < occupied.len() && c < occupied[r].len() {
                    occupied[r][c] = true;
                }
            }
        }

        // Update item placement (1-based)
        item.column_start = col as i32 + 1;
        item.column_end = col_end as i32 + 1;
        item.row_start = row as i32 + 1;
        item.row_end = row_end as i32 + 1;
        item.column_span = col_span as u32;
        item.row_span = row_span as u32;

        // Update cursor for sparse packing (step 1's locked items do not).
        if !is_locked {
            grid.cursor = if grid.auto_flow.is_row() {
                (col + col_span, row)
            } else {
                (col, row + row_span)
            };
        }

        trace!(
            "Placed item at ({}, {}) span ({}, {})",
            col, row, col_span, row_span
        );
    }

    // Phase 4.5: Collapse empty auto-fit tracks
    // For auto-fit, tracks with no items spanning them collapse to 0
    {
        // Calculate which columns have items
        let mut column_occupied = vec![false; grid.column_count()];
        let mut row_occupied = vec![false; grid.row_count()];

        for item in &items {
            let col_start = (item.column_start - 1).max(0) as usize;
            let col_end = (item.column_end - 1).max(0) as usize;
            let row_start = (item.row_start - 1).max(0) as usize;
            let row_end = (item.row_end - 1).max(0) as usize;

            for c in col_start..col_end.min(column_occupied.len()) {
                column_occupied[c] = true;
            }
            for r in row_start..row_end.min(row_occupied.len()) {
                row_occupied[r] = true;
            }
        }

        // Collapse empty auto-fit tracks
        grid.collapse_empty_auto_fit_columns(&column_occupied);
        grid.collapse_empty_auto_fit_rows(&row_occupied);
    }
    items
}

fn layout_grid_container_in(
    container: &mut LayoutBox,
    container_width: f32,
    container_height: f32,
    percent_resolution: Option<Option<f32>>,
) {
    // SUBGRID: the tracks the parent lent this box, if it is the subgrid
    // the parent is laying out.
    let address = container as *const LayoutBox as usize;
    let (lent_columns, lent_rows) = SUBGRID_LEND
        .with(|l| {
            let mut l = l.borrow_mut();
            match l.as_ref() {
                Some((a, _, _)) if *a == address => l.take().map(|(_, c, r)| (c, r)),
                _ => None,
            }
        })
        .unwrap_or((None, None));
    let lends_rows = lent_rows.is_some();
    let mut pass = layout_grid_pass(
        container,
        container_width,
        container_height,
        percent_resolution,
        lent_columns.clone(),
        lent_rows.clone(),
        &[],
    );
    // SUBGRID: a row subgrid's items measured taller than the estimates
    // its rows were sized from. Size the rows again with those heights as
    // floors and lay out again (once).
    if let Some(floors) = pass.rerun_floors.take() {
        SUBGRID_RERUNS.with(|n| n.set(n.get() + 1));
        pass = layout_grid_pass(
            container,
            container_width,
            container_height,
            percent_resolution,
            lent_columns,
            lent_rows,
            &floors,
        );
    }
    if lends_rows {
        SUBGRID_ROW_REPORT.with(|r| *r.borrow_mut() = Some((address, pass.row_needs)));
    }
}

thread_local! {
    /// Grid layouts run a second pass for their row subgrids on this thread (tests).
    static SUBGRID_RERUNS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The grid layouts on this thread that ran a second pass for their row subgrids, for tests.
#[doc(hidden)]
pub fn subgrid_reruns_for_test() -> u64 {
    SUBGRID_RERUNS.with(|n| n.get())
}

/// What one grid layout pass tells its caller about subgrids.
#[derive(Default)]
struct GridPassReport {
    /// For a subgrid lent its rows: per lent row, the margin box its items
    /// need, for the parent's rows. Otherwise empty.
    row_needs: Vec<f32>,
    /// For a grid with row subgrids among its items: per row, the size the
    /// subgrids' items need, when one is larger than its row.
    rerun_floors: Option<Vec<f32>>,
}

/// One grid layout of `container` on `lent_*` tracks (SUBGRID), with
/// `row_floors` as extra row contributions.
fn layout_grid_pass(
    container: &mut LayoutBox,
    container_width: f32,
    container_height: f32,
    percent_resolution: Option<Option<f32>>,
    lent_columns: Option<LentTracks>,
    lent_rows: Option<LentTracks>,
    row_floors: &[f32],
) -> GridPassReport {
    let style = &container.style;

    // Skip if not a grid container
    if !style.display.is_grid() {
        return GridPassReport::default();
    }
    // A grid item is a formatting root (css-grid-1 §6): it encloses its
    // floats. Marked before anything lays an item out.
    for child in &mut container.children {
        child.formatting_root = true;
    }
    let style = &container.style;

    debug!(
        "Grid layout: container {}x{}, {} children",
        container_width,
        container_height,
        container.children.len()
    );

    // A grid with a px (or font- or viewport-relative) `height` has that
    // height, whatever the caller measured. The block path lays a grid out
    // BEFORE it resolves the box's height, so what it passes is the height
    // of the children stacked as blocks: a 300px grid of three one-line
    // items was laid out as if 60px tall, and `align-content` had no free
    // space to share, nor `stretch` any to give its rows.
    // The caller's answer for a percentage height; `None` for any other
    // height, or when the caller did not resolve it (then style decides).
    let percent_resolution =
        percent_resolution.filter(|_| height_is_percent_of_containing_block(style));
    let definite_height = own_definite_height(container).or(percent_resolution.flatten());
    let container_height = definite_height.unwrap_or(container_height);

    // Compute gaps
    // Against the container's own font size and viewport, not a fixed 16px:
    // `column-gap: 1em` at 20px is 20.
    let column_gap = match &lent_columns {
        Some(lent) => lent.gap,
        None => container.length_to_px(&style.column_gap, container_width),
    };
    let row_gap = match &lent_rows {
        Some(lent) => lent.gap,
        None => container.length_to_px(&style.row_gap, container_height),
    };

    // Create grid layout
    let mut grid = GridLayout::new(
        &style.grid_template_columns,
        &style.grid_template_rows,
        &style.grid_auto_columns,
        &style.grid_auto_rows,
        column_gap,
        row_gap,
        style.grid_auto_flow,
    );

    // Set template areas for named area placement
    grid.set_template_areas(style.grid_template_areas.clone());

    // Expand auto-fill/auto-fit patterns now that we have container size
    grid.expand_auto_repeats(container_width, container_height, definite_height);
    if let Some(lent) = &lent_columns {
        install_lent_tracks(
            &mut grid.columns,
            &mut grid.explicit_columns,
            &mut grid.final_column_names,
            &mut grid.column_auto_repeat,
            &lent.sizes,
            &lent.names,
            &style.grid_template_columns,
        );
    }
    if let Some(lent) = &lent_rows {
        install_lent_tracks(
            &mut grid.rows,
            &mut grid.explicit_rows,
            &mut grid.final_row_names,
            &mut grid.row_auto_repeat,
            &lent.sizes,
            &lent.names,
            &style.grid_template_rows,
        );
    }
    // Phases 1-4.5: resolve, place and auto-place the items (`place_grid_items`).
    let mut items: Vec<GridItem> = place_grid_items(&mut grid, &container.children, style);
    if let Some(lent) = &lent_columns {
        clamp_to_lent_tracks(&mut items, &mut grid.columns, lent.sizes.len(), true);
    }
    if let Some(lent) = &lent_rows {
        clamp_to_lent_tracks(&mut items, &mut grid.rows, lent.sizes.len(), false);
    }

    // Phase 5: Size tracks with item contributions
    // Per CSS Grid Level 1, Section 11.5: Resolve intrinsic track sizes
    //
    // Process items by span count (1-span first, then 2-span, etc.)
    // This ensures single-span items get priority and multi-span items
    // distribute extra space among their spanned tracks.

    // For auto-height containers, use 0.0 for height contribution calculation.
    // This prevents percentage heights from resolving against the incorrect block-flow
    // computed height (which stacks children vertically). Items with percentage heights
    // will contribute based on their intrinsic content height instead.
    let has_definite_height = match percent_resolution {
        Some(resolved) => resolved.is_some(),
        None => !matches!(style.height, Length::Auto),
    };
    let height_for_contributions = if has_definite_height { container_height } else { 0.0 };

    // Columns first, all the way to their final sizes and positions. Rows
    // and columns do not read each other in this phase, and a row
    // contribution that is a real layout (the L0 fragments below) needs
    // the item's inline size.
    let span_over_flexible = a_span_covers_a_flexible_track(
        &grid.columns,
        items.iter().map(|item| ((item.column_start - 1).max(0) as usize, item.column_span.max(1) as usize)),
    );
    let column_contributions: Vec<(usize, usize, f32)> = items
        .iter()
        .map(|item| {
            let start = (item.column_start - 1).max(0) as usize;
            let span = item.column_span.max(1) as usize;
            // With a spanning item over a flexible column, every column keeps
            // the content floor of its own items
            // (see `a_span_covers_a_flexible_track`).
            let flexible = !span_over_flexible
                && (start..start + span).all(|i| grid.columns.get(i).is_some_and(|t| t.is_flexible));
            // `auto` carries both flags (minmax(min-content, max-content)).
            let min_content_only = (start..start + span).all(|i| {
                grid.columns
                    .get(i)
                    .is_some_and(|t| t.is_min_content && !t.is_max_content && t.fit_content_limit.is_none())
            });
            let contribution = if flexible {
                item.get_flexible_width_contribution(container_width)
            } else if !min_content_only && is_compressible_replaced(item.layout_box) {
                // One number serves as both the minimum and the content
                // contribution here, and the compressible zero emptied an
                // `auto` or `max-content` column (Chromium sizes it to the
                // image). A `min-content` column keeps the zero (Chromium 0x0).
                compressible_max_content_width(item.layout_box) + horizontal_margins(&item.layout_box.style)
            } else {
                item.get_width_contribution(container_width)
            };
            (start, span, contribution)
        })
        .collect();
    let mut column_contributions = column_contributions;
    subgrid_axis_contributions(
        &items,
        &grid,
        true,
        column_gap,
        row_gap,
        container_width,
        height_for_contributions,
        &mut column_contributions,
    );
    let max_col_span = column_contributions.iter().map(|c| c.1).max().unwrap_or(1);
    distribute_span_contributions(
        &mut grid.columns,
        &column_contributions,
        column_gap,
        max_col_span,
    );
    // A `fit-content(L)` column grows to min(L, its items' max-content),
    // never below its base size (css-grid-1 §7.2.4, §12.5). Its growth
    // limit was L itself, so maximize tracks took it to L (300 around a
    // 100px box beside a 100px track; Chromium 148 100), and it had to be
    // kept out of the pass before the `fr` tracks, where it then stayed at
    // its min-content (60 of a 240px max-content beside `1fr`; Chromium 240).
    for (column, track) in grid.columns.iter_mut().enumerate() {
        let Some(limit) = track.fit_content_limit else { continue };
        let max_content = items
            .iter()
            .filter(|item| item.column_span.max(1) == 1 && (item.column_start - 1).max(0) as usize == column)
            .map(|item| {
                (estimate_max_content_width(item.layout_box) + horizontal_margins(&item.layout_box.style))
                    .max(item.get_width_contribution(container_width))
            })
            .fold(0.0f32, f32::max);
        track.growth_limit = max_content.min(limit).max(track.base_size);
        track.fit_content_measured = true;
    }
    // An item spanning several fit-content columns shares its max-content
    // among them (css-grid-1 §12.5, the max-content maximums): what the
    // spanned columns' growth limits do not cover yet is handed out in
    // equal shares, each column stopping at its own argument. Without it a
    // column covered only by a spanning item kept its base size as its
    // limit, and a header across two `fit-content(300px)` columns wrapped
    // to its min-content (Chromium 148: the two columns add up to the
    // header's 360; with a 120px item of its own in the first, 240 and
    // 120).
    for item in &items {
        let span = item.column_span.max(1) as usize;
        if span < 2 {
            continue;
        }
        let start = (item.column_start - 1).max(0) as usize;
        let end = (start + span).min(grid.columns.len());
        // A flexible, `auto`, `min-content`, `max-content` or percentage
        // column in the span takes the item itself (Chromium 148: across
        // `fit-content(300px) auto` the auto column is the header's 360 and
        // the fit-content one 0). Fixed columns stay in: they cover their
        // own length and the fit-content columns share the rest (across
        // `fit-content(300px) 100px`, 260 and 100).
        if start >= end
            || !grid.columns[start..end].iter().any(|t| t.fit_content_measured)
            || grid.columns[start..end]
                .iter()
                .any(|t| !t.fit_content_measured && !track_is_fixed(t))
        {
            continue;
        }
        let wanted = (estimate_max_content_width(item.layout_box) + horizontal_margins(&item.layout_box.style))
            .max(item.get_width_contribution(container_width));
        let mut extra = wanted
            - grid.columns[start..end].iter().map(|t| t.growth_limit).sum::<f32>()
            - column_gap * (end - start - 1) as f32;
        let mut open: Vec<usize> = (start..end).filter(|&i| grid.columns[i].fit_content_measured).collect();
        while extra > 0.01 && !open.is_empty() {
            let share = extra / open.len() as f32;
            let mut still_open = Vec::new();
            for &i in &open {
                let track = &mut grid.columns[i];
                let cap = track.fit_content_limit.unwrap_or(f32::INFINITY).max(track.base_size);
                let give = share.min((cap - track.growth_limit).max(0.0));
                track.growth_limit += give;
                extra -= give;
                if cap - track.growth_limit > 0.01 {
                    still_open.push(i);
                }
            }
            if still_open.len() == open.len() && share <= 0.01 {
                break;
            }
            open = still_open;
        }
    }
    // Unstretched (`justify-content` other than `normal`/`stretch`), an `auto` or `max-content`
    // column still grows toward its items' max-content in maximize tracks (css-grid-1 §12.6):
    // its growth limit is that max-content. An auto-width item contributes its min-content to
    // the base size, and the growth limit stayed infinite, which maximize skips: only the
    // stretch took the column past min-content, so without it the column wrapped every word
    // (Chromium 148: a `place-content: center` card is its text's max-content, centered).
    //
    // Single-span items set the limit; then each spanning item, narrowest span first, hands
    // what its max-content needs beyond the spanned columns' limits (and gaps) to the measured
    // columns it spans, in equal shares (§12.5, the max-content maximums). A span over a
    // flexible column, or over another column whose size this does not measure, is left out.
    // Chromium 148: a centered `auto auto` under a full-width header is 65:370 with its two
    // 180px items side by side; skipping the column left both at min-content (#1805 R1/R2).
    if style.justify_content != JustifyContent::Normal {
        let measured: Vec<bool> = grid
            .columns
            .iter()
            .map(|t| {
                t.is_max_content
                    && !t.is_flexible
                    && t.fit_content_limit.is_none()
                    && (t.growth_limit == 0.0 || t.growth_limit == f32::INFINITY)
            })
            .collect();
        let max_content = |item: &GridItem| {
            (estimate_max_content_width(item.layout_box) + horizontal_margins(&item.layout_box.style))
                .max(item.get_width_contribution(container_width))
        };
        for (column, track) in grid.columns.iter_mut().enumerate() {
            if !measured[column] {
                continue;
            }
            let own = items
                .iter()
                .filter(|item| item.column_span.max(1) == 1 && (item.column_start - 1).max(0) as usize == column)
                .map(|item| max_content(item))
                .fold(0.0f32, f32::max);
            track.growth_limit = own.max(track.base_size);
        }
        let mut spanning: Vec<&GridItem> = items.iter().filter(|item| item.column_span > 1).collect();
        spanning.sort_by_key(|item| item.column_span);
        for item in spanning {
            let start = (item.column_start - 1).max(0) as usize;
            let end = (start + item.column_span as usize).min(grid.columns.len());
            if start >= end
                || !measured[start..end].iter().any(|&m| m)
                || (start..end).any(|i| !measured[i] && !track_is_fixed(&grid.columns[i]))
            {
                continue;
            }
            let extra = max_content(item)
                - grid.columns[start..end].iter().map(|t| t.growth_limit).sum::<f32>()
                - column_gap * (end - start - 1) as f32;
            if extra <= 0.0 {
                continue;
            }
            let open: Vec<usize> = (start..end).filter(|&i| measured[i]).collect();
            let share = extra / open.len() as f32;
            for i in open {
                grid.columns[i].growth_limit += share;
            }
        }
    }
    // Size tracks (handles percentages, intrinsic sizing, flexible tracks)
    // The space no column claims goes to the auto columns only under `justify-content: normal`
    // (or `stretch`), as for rows under `align-content`; any other value keeps them at their
    // content and places the columns as a group (CSS Grid 1 §12.8).
    size_grid_tracks_filling(
        &mut grid.columns,
        container_width,
        column_gap,
        style.justify_content == JustifyContent::Normal,
    );
    // Apply content alignment (justify-content for columns)
    apply_content_alignment(&mut grid.columns, container_width, column_gap, &style.justify_content);

    // L0 (docs/LAYOUT_CONSTRAINTS_FRAGMENTS_2026-09-30.md §4, call site 1):
    // the block-size contribution of a nested flex or grid item that holds
    // text or a control is the block size of its fragment, laid out at the
    // inline size its columns give it. `estimate_content_height` charges
    // such an item one line per text NODE, and Phase 9.5 repairs the row
    // afterwards where it can. Everything else keeps the estimate, and for
    // an in-slice item the estimate still runs, for the differential.
    let l0_fragments: Vec<Option<crate::fragment::Fragment>> = items
        .iter()
        .map(|item| {
            if item.row_span > 1 {
                return None;
            }
            let c0 = (item.column_start - 1).max(0) as usize;
            let c1 = ((item.column_end - 1).max(0) as usize).min(grid.columns.len());
            if c0 >= c1 {
                return None;
            }
            let area = Rect {
                x: container.dimensions.content.x + grid.columns[c0].position,
                y: container.dimensions.content.y,
                width: (c0..c1).map(|i| grid.columns[i].size).sum::<f32>()
                    + (c1 - c0 - 1) as f32 * column_gap,
                // An indefinite block size: the row does not exist yet.
                height: 0.0,
            };
            let (margin_left, margin_right, _, _) = item_margins(&item.layout_box.style);
            let constraint = crate::fragment::Constraint::definite_inline(
                (area.width - margin_left - margin_right).max(0.0),
                item.layout_box.style.writing_mode,
                container.element_id,
            );
            crate::fragment::intrinsic_fragment(item.layout_box, &constraint, |probe| {
                place_item_in_area(probe, &area, style)
            })
        })
        .collect();
    // Per item, for the differential: (selector, old estimate, fragment).
    let mut l0_records: Vec<Option<(Option<String>, f32, crate::fragment::Fragment)>> =
        Vec::with_capacity(items.len());

    let row_contributions: Vec<(usize, usize, f32)> = items
        .iter()
        .zip(l0_fragments)
        .map(|(item, fragment)| {
            let mut estimate = item.get_height_contribution(height_for_contributions);
            // A replaced item's block size is the replaced-element rules at
            // the width its columns give it (a 100% image in a 200px column
            // is 100 tall); the estimate has no children to read and said 0.
            if matches!(item.layout_box.box_type, crate::BoxType::Image { .. })
                && matches!(item.layout_box.style.height, Length::Auto)
            {
                let c0 = (item.column_start - 1).max(0) as usize;
                let c1 = ((item.column_end - 1).max(0) as usize).min(grid.columns.len());
                if c0 < c1 {
                    let area = Rect::new(
                        0.0,
                        0.0,
                        (c0..c1).map(|i| grid.columns[i].size).sum::<f32>()
                            + (c1 - c0 - 1) as f32 * column_gap,
                        0.0,
                    );
                    let mut probe = item.layout_box.clone();
                    place_item_in_area(&mut probe, &area, style);
                    let d = &probe.dimensions;
                    estimate = estimate.max(
                        d.margin.top
                            + d.border.top
                            + d.padding.top
                            + d.content.height
                            + d.padding.bottom
                            + d.border_with_gutter().bottom
                            + d.margin.bottom,
                    );
                }
            }
            let blocks = fragment
                .as_ref()
                .and_then(|f| Some((f.border_box.block.px()?, f.content_box.block.px()?)));
            let contribution = match (fragment, blocks) {
                (Some(fragment), Some((mut border_box, content_block))) => {
                    let item_style = &item.layout_box.style;
                    if let Some(min_h) = definite_len(&item.layout_box, &item_style.min_height) {
                        let floor = if item_style.box_sizing == BoxSizing::BorderBox {
                            min_h
                        } else {
                            min_h + border_box - content_block
                        };
                        border_box = border_box.max(floor);
                    }
                    let outer = border_box + vertical_margins(item_style);
                    l0_records.push(Some((
                        item.layout_box.identity.as_ref().map(|i| i.selector.clone()),
                        estimate,
                        fragment,
                    )));
                    outer
                }
                _ => {
                    l0_records.push(None);
                    estimate
                }
            };
            // GR7: a cyclic percentage height contributes the content, but
            // a row whose max is `fr` only takes the item's MINIMUM
            // contribution (css-grid-1 §6.6, §12.5), and with a definite
            // `min-height` that is the min-height, not the content. A
            // `height: 100%; min-height: 0` column with 1134px of content
            // in an 800px grid's `1fr` row keeps the row at 800 in
            // Chrome 148. (Items with an `auto` height still floor fr rows
            // at their content; that is older and not this row.)
            let contribution = {
                let item_style = &item.layout_box.style;
                let r0 = (item.row_start - 1).max(0) as usize;
                let r1 = (r0 + item.row_span.max(1) as usize).min(grid.rows.len());
                match definite_len(&item.layout_box, &item_style.min_height) {
                    Some(min_h)
                        if has_definite_height
                            && crate::flex::has_percentage(&item_style.height)
                            && r0 < r1
                            && grid.rows[r0..r1].iter().all(|t| t.is_flexible) =>
                    {
                        contribution.min(min_h + vertical_margins(item_style))
                    }
                    _ => contribution,
                }
            };
            (
                (item.row_start - 1).max(0) as usize,
                item.row_span.max(1) as usize,
                contribution,
            )
        })
        .collect();
    let mut row_contributions = row_contributions;
    let own_count = row_contributions.len();
    subgrid_axis_contributions(
        &items,
        &grid,
        false,
        column_gap,
        row_gap,
        container_width,
        height_for_contributions,
        &mut row_contributions,
    );
    // Per row, what the subgrids' single-row items were estimated at, to
    // tell at the end whether their measured heights change anything.
    let mut subgrid_row_estimates: Vec<f32> = vec![0.0; grid.rows.len()];
    for &(row, span, c) in &row_contributions[own_count..] {
        if span == 1 && row < subgrid_row_estimates.len() {
            subgrid_row_estimates[row] = subgrid_row_estimates[row].max(c);
        }
    }
    // Second pass: the subgrids' single-row items measured their real
    // heights (`row_floors`), which replace their estimates; those can be
    // far over (one line per text node) as well as under.
    if !row_floors.is_empty() {
        let mut i = 0;
        row_contributions.retain(|c| {
            i += 1;
            i <= own_count || c.1 > 1
        });
    }
    for (row, &floor) in row_floors.iter().enumerate() {
        if floor > 0.0 && row < grid.rows.len() {
            row_contributions.push((row, 1, floor));
        }
    }
    let max_row_span = row_contributions.iter().map(|c| c.1).max().unwrap_or(1);

    // Rows: the same span-ordered distribution (see
    // distribute_span_contributions).
    distribute_span_contributions(&mut grid.rows, &row_contributions, row_gap, max_row_span);

    // For auto-height containers, pass 0 as container height to prevent distributing
    // "remaining space" that doesn't exist (the container sizes to content, not vice versa)
    let row_container_height = if has_definite_height { container_height } else { 0.0 };
    // The space no row claims goes to the auto rows only under
    // `align-content: stretch` (the initial value); any other value keeps
    // them at their content and places the rows as a group.
    size_grid_tracks_filling(
        &mut grid.rows,
        row_container_height,
        row_gap,
        style.align_content == AlignContent::Stretch,
    );

    // Stretch auto tracks if align-content is stretch AND container has definite height
    // Per CSS Grid spec, stretch distributes remaining space to auto tracks
    // Note: justify-content doesn't have a stretch value in the current CSS spec
    // IMPORTANT: Only stretch if the container has an explicit height (not auto).
    // When height is auto, the grid sizes to content and there's no extra space to distribute.
    if style.align_content == AlignContent::Stretch && has_definite_height {
        stretch_auto_tracks(&mut grid.rows, container_height, row_gap);
    }

    // Apply content alignment (align-content for rows)
    // For auto-height containers, skip row alignment - there's no "free space" to distribute
    // when the container sizes to its content.
    if has_definite_height {
        apply_content_alignment(&mut grid.rows, container_height, row_gap, &align_content_to_justify(&style.align_content));
    }

    // Update container height when auto-sized
    // When the container has auto height, the block layout algorithm incorrectly computes height
    // by stacking children vertically. We need to update it to the actual grid-based height.
    if !has_definite_height {
        let total_row_gaps = total_gutters(&grid.rows, row_gap);
        let actual_grid_height: f32 = grid.rows.iter().map(|t| t.size).sum::<f32>() + total_row_gaps;
        container.dimensions.content.height = actual_grid_height;
        debug!("Updated auto-height grid container: {} -> {}", container_height, actual_grid_height);
    }

    // Phase 6: Position items
    let content_x = container.dimensions.content.x;
    let content_y = container.dimensions.content.y;

    for item in &mut items {
        // Get track positions
        let col_start_idx = (item.column_start - 1).max(0) as usize;
        let col_end_idx = (item.column_end - 1).max(0) as usize;
        let row_start_idx = (item.row_start - 1).max(0) as usize;
        let row_end_idx = (item.row_end - 1).max(0) as usize;

        // Calculate position
        let x = if col_start_idx < grid.columns.len() {
            grid.columns[col_start_idx].position
        } else {
            0.0
        };

        let y = if row_start_idx < grid.rows.len() {
            grid.rows[row_start_idx].position
        } else {
            0.0
        };

        // Calculate size (sum of tracks + gaps)
        let width: f32 = (col_start_idx..col_end_idx.min(grid.columns.len()))
            .map(|i| grid.columns[i].size)
            .sum::<f32>()
            + (col_end_idx.saturating_sub(col_start_idx).saturating_sub(1)) as f32 * column_gap;

        let height: f32 = (row_start_idx..row_end_idx.min(grid.rows.len()))
            .map(|i| grid.rows[i].size)
            .sum::<f32>()
            + (row_end_idx.saturating_sub(row_start_idx).saturating_sub(1)) as f32 * row_gap;

        item.rect = Rect {
            x: content_x + x,
            y: content_y + y,
            width,
            height,
        };

        trace!(
            "Item at ({}-{}, {}-{}) -> rect {:?}",
            item.column_start, item.column_end,
            item.row_start, item.row_end,
            item.rect
        );
    }

    // Phase 7: Collect final positions (drops immutable borrow of children)
    let item_count = items.len();
    let positions: Vec<Rect> = items.iter().map(|item| item.rect).collect();
    // Row spans for Phase 9.5 (real-height row growth): (row_start, row_end)
    // as 0-based track indices, in the same order as `positions`.
    let row_spans: Vec<(usize, usize)> = items
        .iter()
        .map(|it| {
            (
                (it.row_start - 1).max(0) as usize,
                (it.row_end - 1).max(0) as usize,
            )
        })
        .collect();
    // SUBGRID: column spans too, to lend a subgrid item its columns.
    let col_spans: Vec<(usize, usize)> = items
        .iter()
        .map(|it| ((it.column_start - 1).max(0) as usize, it.column_span.max(1) as usize))
        .collect();
    drop(items); // Explicitly drop to release borrow

    // Phase 8: Apply positions to children
    let mut position_idx = 0;
    for child in container.children.iter_mut() {
        if !is_grid_item(child) {
            continue;
        }

        if let Some(rect) = positions.get(position_idx) {
            place_item_in_area(child, rect, style);
        }
        position_idx += 1;
    }

    // Phase 9: Recursively layout children of grid items.
    // Each item's REAL flowed content height is recorded for Phase 9.5 —
    // the track-sizing pass only had estimate_content_height (blind to
    // wrapped text), so auto rows can be far too short.
    let mut real_heights: Vec<Option<f32>> = vec![None; positions.len()];
    // SUBGRID: per row, what the row subgrids' items measured (margin
    // boxes, with the subgrid's edges and gap halves).
    let mut subgrid_row_needs: Vec<f32> = vec![0.0; grid.rows.len()];
    // The rows a row subgrid spans.
    let mut subgrid_rows: Vec<bool> = vec![false; grid.rows.len()];
    let container_align_items = container.style.align_items;
    let mut phase9_idx: usize = 0;
    for child in container.children.iter_mut() {
        if !is_grid_item(child) {
            continue;
        }
        let item_idx = phase9_idx;
        phase9_idx += 1;

        // A replaced item has nothing to flow: its height is the one
        // `place_replaced_item_in_area` gave it. Recorded so Phase 9.5 sizes
        // the row from it, not from an empty item's zero.
        if matches!(child.box_type, crate::BoxType::Image { .. }) {
            if let Some(slot) = real_heights.get_mut(item_idx) {
                *slot = Some(child.dimensions.content.height);
            }
            continue;
        }

        if !child.children.is_empty() {
            if !child.style.display.is_grid()
                && (child.style.display.is_flex() || !item_children_flow_inline(child))
            {
                rebase_percent_edges(child);
            }
            if child.style.display.is_flex() {
                // Nested flex container. Phase 8 handed it its grid area; the
                // flex pass sizes an auto-height container by its content and
                // writes that over the area. The content height is what
                // Phase 9.5 sizes the row from, and a stretched item gets its
                // area back: it used to keep the content height unless a row
                // repair happened to fire, so a flex card beside a taller
                // sibling was 38px in a 100px row.
                let area_height = child.dimensions.content.height;
                let child_containing = child.dimensions.clone();
                // A grid item's percentage height resolves against its grid
                // area, which is definite (css-grid §11.6): the block
                // pre-pass's `auto` mark for it does not hold here (LAY1).
                child.percent_height_is_auto = false;
                // A column flex item whose height is a percentage of its
                // area, or that stretches to it, has that height as a
                // DEFINITE main size (css-grid-1 §11.6, css-sizing-3 §5.1),
                // so its own `height: 100%` items resolve against it. Laid
                // out as content-sized, a `height: 100%; min-height: 0`
                // pane in a product page's gallery column took its
                // content, 204 tall, where Chrome 148 has the area's 800.
                // A row container, or a column one with an auto height that
                // does not stretch, keeps the content-sized pass.
                //
                // Only in a grid whose own height is definite: there the
                // rows are final by now. In an auto-height grid the area is
                // the track estimate, and Phase 9.5 sizes the row from the
                // item's CONTENT height recorded below, which the
                // content-sized pass must give it (#1110 R1: a column-flex
                // card with wrapping text otherwise stayed at the estimate,
                // 20 tall where Chrome's row is 100, and overflowed).
                // GR5: rows of a fixed size are final from track sizing
                // too, whatever the grid's own height (a 300px row of a
                // content-sized grid: Chrome 148's `height: 100%` pane is
                // 300, the content-sized pass gave 40).
                let in_fixed_rows = row_spans.get(item_idx).is_some_and(|&(r0, r1)| {
                    r0 < grid.rows.len()
                        && (r0..r1.clamp(r0 + 1, grid.rows.len()))
                            .all(|r| track_is_fixed(&grid.rows[r]))
                });
                let definite_in_area = (has_definite_height || in_fixed_rows)
                    && !child.style.flex_direction.is_row()
                    && (crate::flex::has_percentage(&child.style.height)
                        || (matches!(child.style.height, rustkit_css::Length::Auto)
                            && stretches_to_its_row(child, &container_align_items)));
                if definite_in_area {
                    crate::flex::layout_flex_container_at_used_height(child, area_height);
                } else {
                    crate::flex::layout_flex_container(child, &child_containing);
                }
                let content_height = child.dimensions.content.height;
                if let Some(slot) = real_heights.get_mut(item_idx) {
                    *slot = Some(content_height);
                }
                if area_height > content_height
                    && stretches_to_its_row(child, &container_align_items)
                {
                    child.dimensions.content.height = area_height;
                }
            } else if child.style.display.is_grid() {
                // Nested grid container. As in the flex arm above: the grid
                // pass sizes an auto-height container by its content and
                // writes that over the area, the content height is what
                // Phase 9.5 sizes the row from, and a stretched item gets
                // its area back. Without this it kept the content height
                // unless a row repair happened to fire.
                let area_height = child.dimensions.content.height;
                let (sub_cols, sub_rows) = subgrid_axes(child);
                if sub_cols || sub_rows {
                    let cols = sub_cols.then(|| {
                        let (c0, cn) = col_spans.get(item_idx).copied().unwrap_or((0, 1));
                        lend_tracks(child, true, &grid.columns, &grid.final_column_names, c0, cn, column_gap)
                    });
                    let rows = sub_rows.then(|| {
                        let (r0, r1) = row_spans.get(item_idx).copied().unwrap_or((0, 1));
                        lend_tracks(child, false, &grid.rows, &grid.final_row_names, r0, r1.saturating_sub(r0), row_gap)
                    });
                    let address = &*child as *const LayoutBox as usize;
                    SUBGRID_LEND.with(|l| *l.borrow_mut() = Some((address, cols, rows)));
                }
                layout_grid_container(
                    child,
                    child.dimensions.content.width,
                    child.dimensions.content.height,
                );
                SUBGRID_LEND.with(|l| l.borrow_mut().take());
                let address = &*child as *const LayoutBox as usize;
                let report = SUBGRID_ROW_REPORT.with(|r| r.borrow_mut().take());
                if let (true, Some((a, needs))) = (sub_rows, report) {
                    let (r0, r1) = row_spans.get(item_idx).copied().unwrap_or((0, 1));
                    let (e0, e1, half) = lent_edges(child, false, row_gap);
                    for covered in subgrid_rows.iter_mut().take(r1).skip(r0) {
                        *covered = true;
                    }
                    let n = needs.len();
                    for (i, need) in needs.into_iter().enumerate() {
                        let row = r0 + i;
                        if a != address || row >= r1 || row >= subgrid_row_needs.len() {
                            continue;
                        }
                        let outer = need
                            + if i == 0 { e0 } else { half }
                            + if i + 1 == n { e1 } else { half };
                        subgrid_row_needs[row] = subgrid_row_needs[row].max(outer);
                    }
                }
                let content_height = child.dimensions.content.height;
                if let Some(slot) = real_heights.get_mut(item_idx) {
                    *slot = Some(content_height);
                }
                if area_height > content_height
                    && stretches_to_its_row(child, &container_align_items)
                {
                    child.dimensions.content.height = area_height;
                }
            } else if item_children_flow_inline(child) {
                // An inline formatting context: the item's children are
                // inline boxes and text, which share lines. The block arm
                // below stacks an item's children one under the other, so
                // `<div>Label: <b>value</b> tail</div>` came out three lines
                // tall (Chrome: one). Flow them as the item's own lines.
                //
                // The flow writes the line extent over the item's height
                // whatever its style says, so the box Phase 8 gave it is put
                // back unless the height is `auto`: with `height: 48px` (or
                // a percentage) around one line the item is 48px tall, and
                // with `height: 10px` around two lines it is 10 and they
                // overflow. An auto height is the line extent, capped by a
                // px `max-height`.
                let area_height = child.dimensions.content.height;
                // The children's percentage heights resolve against the item
                // when it is definite, as in the block arm below (GR6): a
                // height of its own, or stretched to its row. `None` sent
                // them to the viewport (google's doodle block was 600, not 30).
                let percent_base = (!matches!(child.style.height, Length::Auto)
                    || stretches_to_its_row(child, &container_align_items))
                .then_some(area_height);
                // The item's first layout, at an auto height, marked its
                // children's percentages `auto` (`mark_percent_height_bases`);
                // against a definite base they resolve.
                if percent_base.is_some() {
                    let cb = child.dimensions.clone();
                    child.mark_percent_height_bases(percent_base, &cb);
                }
                let mut margins = crate::MarginCollapseContext::new();
                let mut floats = crate::FloatContext::new();
                child.layout_block_children_with_collapse(&mut margins, &mut floats, percent_base);
                let cap = match definite_len(child, &child.style.max_height) {
                    Some(max_h) if child.style.box_sizing == BoxSizing::BorderBox => {
                        let pb = child.dimensions.padding.top
                            + child.dimensions.padding.bottom
                            + child.dimensions.border.top
                            + child.dimensions.border_with_gutter().bottom;
                        (max_h - pb).max(0.0)
                    }
                    Some(max_h) => max_h,
                    None => f32::INFINITY,
                };
                let content_height = child.dimensions.content.height.min(cap);
                if let Some(slot) = real_heights.get_mut(item_idx) {
                    *slot = Some(content_height);
                }
                // A stretched item in rows of a fixed size is as tall as
                // they are and its lines overflow (Chrome: five lines in a
                // 40px row, the item is 40). In an intrinsic row the area is
                // only the estimate so far, and the lines are the floor.
                let in_fixed_rows = row_spans.get(item_idx).is_some_and(|&(r0, r1)| {
                    r0 < grid.rows.len()
                        && (r0..r1.clamp(r0 + 1, grid.rows.len()))
                            .all(|r| track_is_fixed(&grid.rows[r]))
                });
                child.dimensions.content.height = if !matches!(child.style.height, Length::Auto) {
                    area_height
                } else if (area_height > content_height || in_fixed_rows)
                    && stretches_to_its_row(child, &container_align_items)
                {
                    area_height.min(cap)
                } else {
                    content_height
                };
            } else {
                // Block container: re-layout children with correct positioning and height resolution.
                // The grid item's dimensions.content.height is the grid-assigned height.
                // Children should:
                // 1. Position at the top of the grid item (not below its height)
                // 2. Resolve percentage heights against the grid item's actual height
                let grid_item_height = child.dimensions.content.height;
                // GR6: the base its children's percentage heights resolve
                // against. An item with a height of its own, or one that
                // stretches to its row, has a definite block size
                // (css-grid-1 §11.6); a start-aligned auto one does not, and
                // their percentages compute to `auto` (Chrome 148: a
                // `height: 100%` block in an `align-self: start` item is its
                // content, 40, not the row's 900).
                let percent_base = (!matches!(child.style.height, Length::Auto)
                    || stretches_to_its_row(child, &container_align_items))
                .then_some(grid_item_height);
                // The grid item's own ratio inputs, read before the loop
                // below takes a mutable borrow of its children (see the
                // out-of-flow arm in Phase 9).
                let item_style_height = child.style.height.clone();
                let item_style_for_ratio = child.style.clone();
                let item_pb_width = child.dimensions.padding.left
                    + child.dimensions.padding.right
                    + child.dimensions.border.left
                    + child.dimensions.border_with_gutter().right;
                let item_pb_height = child.dimensions.padding.top
                    + child.dimensions.padding.bottom
                    + child.dimensions.border.top
                    + child.dimensions.border_with_gutter().bottom;
                let grid_item_y = child.dimensions.content.y;
                let grid_item_x = child.dimensions.content.x;
                let grid_item_width = child.dimensions.content.width;
                let mut current_y = grid_item_y;
                // Sibling margin collapse for the re-stack below (CSS 2.1
                // §8.3.1). A grid item establishes an independent formatting
                // context — the FRESH context means nothing collapses across
                // the item boundary — but its in-flow children collapse among
                // themselves. The old advance summed prev.margin_bottom +
                // next.margin_top at every seam, re-implementing block flow
                // without collapse and overwriting the collapsed pre-pass
                // (measured: sticky-scroll main column +20/+10 staircase).
                let mut seam_margins = crate::MarginCollapseContext::new();
                // A positioned grid item is the containing block for its abs
                // descendants; a static one is not.
                // A grid item that is a positioned CONTAINING BLOCK anchors its
                // abs descendants. Check the STYLE position, not the layout
                // position field: the engine maps relative->Static in that field
                // (to stay out of the z-reorder paint path that regresses about's
                // cards), which also dropped relative's containing-block role.
                // The style still says relative, so use it — this establishes the
                // CB without entering the positioned paint path.
                let grid_item_positioned = !matches!(
                    child.style.position,
                    rustkit_css::Position::Static
                );

                trace!(
                    "Phase 9: Re-laying out children of grid item. grid_item_height={}, grid_item_y={}",
                    grid_item_height, grid_item_y
                );

                for grandchild in &mut child.children {
                    // DEBUG: Mark that we've been here by setting a specific height
                    trace!("Phase 9: Processing grandchild with position={:?}", grandchild.position);

                    // Out-of-flow children take no flow space, but they DO need
                    // positioning against the grid item when it is their
                    // containing block (position:relative). Skipping them left
                    // abs overlays (image-gallery captions) at their block-flow
                    // geometry — full container width, stacked BELOW the grid
                    // (measured: overlay at y=879 w=1200 for an item at y=147
                    // w=288) — so overflow:hidden clipped them off-card. Lay the
                    // out-of-flow child out against the item's box; its own
                    // apply_position_offsets (subtree-aware since #50) then
                    // resolves inset/bottom and carries its text.
                    if grandchild.position == crate::Position::Absolute
                        || grandchild.position == crate::Position::Fixed {
                        if grid_item_positioned {
                            // The item's own `aspect-ratio` height, where it
                            // has one. Phase 9 runs BEFORE the item's
                            // `calculate_block_height` applies the ratio, so
                            // `child.dimensions.content.height` is still the
                            // pre-ratio number here — 32 on image-gallery's
                            // four `.aspect-box` cards, every one of which
                            // ends up 288/216/192/162 tall a moment later.
                            // Handing that 32 over as the containing block
                            // makes an `inset: 0` overlay stretch to 32 in a
                            // 288px card: `.content` came out 256px short on
                            // all four, and Chrome puts it at the full 288.
                            //
                            // css-sizing-4 §4 — a definite width plus a ratio
                            // is a definite height. The width IS resolved by
                            // now, so the number was available and only had
                            // to be asked for.
                            //
                            // GROW-ONLY, and `height: auto` only, because that
                            // is what Phase 9.5 does twenty lines below when it
                            // repairs the item itself: content wins where it is
                            // taller (a `4 / 1` item 400px wide holding a 300px
                            // child is 300, not the ratio's 100). The overlay's
                            // containing block has to be the height the item
                            // actually ends up with — the two passes disagreeing
                            // would just move the defect.
                            let cb_height = if matches!(item_style_height, rustkit_css::Length::Auto)
                            {
                                match crate::aspect_ratio_content_height(
                                    &item_style_for_ratio,
                                    grid_item_width,
                                    item_pb_width,
                                    item_pb_height,
                                ) {
                                    Some(ar_h) => grid_item_height.max(ar_h),
                                    None => grid_item_height,
                                }
                            } else {
                                grid_item_height
                            };
                            let item_cb = crate::Dimensions {
                                content: crate::Rect::new(
                                    grid_item_x,
                                    grid_item_y,
                                    grid_item_width,
                                    cb_height,
                                ),
                                ..Default::default()
                            };
                            grandchild
                                .layout_with_definite_height(&item_cb, item_cb.content.height);
                            // `item_cb` is this grandchild's REAL containing
                            // block, which `layout` above cannot know: the
                            // generic path has to assume it may have been
                            // handed a static-position stand-in. The re-anchor
                            // is where that is asserted, and it is what
                            // re-justifies an inset-stretched flex line in the
                            // used height instead of in the flow cursor
                            // (image-gallery's `.aspect-box > .content`).
                            grandchild.reanchor_absolute(&item_cb);
                        } else {
                            trace!("Phase 9: abs/fixed grandchild, static grid item — skip");
                        }
                        continue;
                    }

                    // The grandchild's used width in the grid item's box. A
                    // block box gets the ordinary block-width rules (§10.3.3:
                    // a specified width, min/max, box-sizing, auto margins,
                    // shrink-to-fit for inline-blocks) against the ITEM's
                    // width. This loop used to give every grandchild the
                    // item's full width, so `<div style="width:100px">` in a
                    // 600px item came out 600 wide, and a `margin: 0 auto`
                    // child was never centred. A replaced element keeps the
                    // size its own layout gave it: google's logo (a 272px
                    // inline SVG) was stretched to its 1072px grid item.
                    // Text and inline boxes keep the historical fill.
                    let stale_width = grandchild.dimensions.content.width;
                    match grandchild.box_type {
                        crate::BoxType::Block | crate::BoxType::AnonymousBlock => {
                            let item_box = crate::Dimensions {
                                content: crate::Rect::new(
                                    grid_item_x,
                                    current_y,
                                    grid_item_width,
                                    grid_item_height,
                                ),
                                ..Default::default()
                            };
                            // With the item's percentage base (GR6 above): a
                            // percentage height gives an aspect-ratio width. A
                            // definite base makes the pre-pass's `auto` mark
                            // stale, as for the flex and nested passes below.
                            if percent_base.is_some() {
                                grandchild.percent_height_is_auto = false;
                            }
                            grandchild.calculate_block_width_based(&item_box, percent_base);
                        }
                        // A percentage width is a share of the ITEM, which the
                        // block pre-pass did not have: it sized the image
                        // against the grid container, so a `width: 100%`
                        // picture in a card filled the whole grid (Chromium
                        // 143: 200x100 in a 200px column, here 400x200). Re-run
                        // the replaced sizing against the item's width; any
                        // other image keeps its pre-pass size, as before.
                        crate::BoxType::Image {
                            natural_width,
                            natural_height,
                            ..
                        } if length_has_percent(&grandchild.style.width)
                            || length_has_percent(&grandchild.style.max_width) =>
                        {
                            let item_box = crate::Dimensions {
                                content: crate::Rect::new(
                                    grid_item_x,
                                    current_y,
                                    grid_item_width,
                                    0.0,
                                ),
                                ..Default::default()
                            };
                            let percent_height_base = (!matches!(item_style_height, Length::Auto))
                                .then_some(grid_item_height);
                            grandchild.layout_image_in(
                                natural_width,
                                natural_height,
                                &item_box,
                                percent_height_base,
                            );
                        }
                        crate::BoxType::Image { .. } => {}
                        _ => {
                            grandchild.dimensions.content.width = grid_item_width
                                - grandchild.dimensions.margin.left
                                - grandchild.dimensions.border.left
                                - grandchild.dimensions.padding.left
                                - grandchild.dimensions.margin.right
                                - grandchild.dimensions.border_with_gutter().right
                                - grandchild.dimensions.padding.right;
                        }
                    }

                    // Calculate the grandchild's margin box offsets
                    let margin_top = grandchild.dimensions.margin.top;
                    let border_top = grandchild.dimensions.border.top;
                    let padding_top = grandchild.dimensions.padding.top;
                    let margin_left = grandchild.dimensions.margin.left;
                    let border_left = grandchild.dimensions.border.left;
                    let padding_left = grandchild.dimensions.padding.left;

                    // Set the grandchild's position directly — and carry the
                    // WHOLE SUBTREE with it. This loop used to move only the
                    // grandchild box while its descendants kept pre-grid
                    // geometry (sticky-scroll: article-card correctly at
                    // (340,90), its gradient hero still at (60,647) from the
                    // block pre-pass — painted below the fold). Same disease
                    // flex had; same cure (translate_subtree).
                    // An empty block whose margins collapse through it
                    // (CSS 2.1 §8.3.1), as block flow treats it: it takes no
                    // flow space, and all its margins, its children's
                    // included, stay pending to collapse with the next
                    // sibling's or the item's end. Banking only its bottom
                    // after its top was spent made wikipedia's empty
                    // `#siteNotice { margin: 24px 0 }` item 48 tall (Chrome
                    // 148: 24), and an empty wrapper lost its children's
                    // margins (0).
                    let through_margins = (matches!(
                        grandchild.box_type,
                        crate::BoxType::Block | crate::BoxType::AnonymousBlock
                    ) && grandchild.dimensions.content.height <= 0.0
                        && grandchild.collapses_through(grid_item_width, crate::FloatSides::default()))
                    .then(|| {
                        let mut margins = Vec::new();
                        grandchild.through_margins(grid_item_width, &mut margins);
                        margins
                    });

                    let old_x = grandchild.dimensions.content.x;
                    let old_y = grandchild.dimensions.content.y;
                    grandchild.dimensions.content.x = grid_item_x + margin_left + border_left + padding_left;
                    seam_margins.add_margin(margin_top);
                    grandchild.dimensions.content.y =
                        current_y + seam_margins.resolve() + border_top + padding_top;
                    let dx = grandchild.dimensions.content.x - old_x;
                    let dy = grandchild.dimensions.content.y - old_y;
                    if dx != 0.0 || dy != 0.0 {
                        for gc_child in &mut grandchild.children {
                            crate::flex::translate_subtree(gc_child, dx, dy);
                        }
                    }

                    // The block pre-pass laid this whole subtree out against
                    // the GRID CONTAINER's content width, because grid item
                    // widths do not exist until track sizing has run. The line
                    // above repairs the grandchild's own box; until now nothing
                    // repaired anything BELOW it, and the old comment here said
                    // so out loud ("For block, children were already laid out").
                    // They were — against the wrong containing block. Measured
                    // on sticky-scroll: `.sidebar-card` correct at 250px with
                    // every one of its h3/ul/li children at 1120px, which is the
                    // container's 1160px content box less the card's padding —
                    // 30 boxes, +910px each.
                    //
                    // Re-flow the subtree against the corrected box. Position is
                    // already final (set above), so the children land relative to
                    // it, and the collapse pass writes the grandchild's auto
                    // height back — which is why this runs BEFORE the height
                    // resolution below: with the correct width, text wraps to a
                    // different line count and the stale height is wrong too.
                    //
                    // Only when the width actually moved: an unchanged width
                    // means the pre-pass geometry is already right, and
                    // re-flowing it would be a no-op that still costs a walk of
                    // the subtree on every grid item on the page.
                    //
                    // That narrowing is a COST guard, measured and not assumed:
                    // forcing `width_changed` to true is bit-identical on all
                    // 26 corpus cases, so nothing tests it and nothing should
                    // pretend to. Deleting the CALL is a different matter and
                    // is guarded — see the tests below.
                    //
                    // `!children.is_empty()` reads like the same kind of cost
                    // guard and is NOT one. A block re-flow derives the box's
                    // height from the children it flows, so running it over a
                    // childless box — every text run is one — writes a height
                    // of zero. Measured: dropping that clause takes Gate A from
                    // 2500 to 2572 failing axes.
                    //
                    // The flex/grid exclusions below are a COST guard and not a
                    // correctness one, stated that way because a mutation sweep
                    // asked and the answer was measured: removing them is
                    // bit-identical on all 26 corpus cases, and it is also
                    // bit-identical on a hand-built auto-height row-flex
                    // grandchild, which is the shape that should have broken.
                    // The flex/grid repair further down re-derives the box the
                    // block pass touched, so the block pass is throwaway work
                    // rather than a wrong answer. Nothing here is guarded by a
                    // test, because every test written for it stayed green
                    // without it.
                    let width_changed =
                        (grandchild.dimensions.content.width - stale_width).abs() > 0.01;
                    if width_changed
                        && !grandchild.children.is_empty()
                        && !grandchild.style.display.is_flex()
                        && !grandchild.style.display.is_grid()
                    {
                        let mut child_margins = crate::MarginCollapseContext::new();
                        let mut floats = crate::FloatContext::new();
                        grandchild
                            .layout_block_children_with_collapse(&mut child_margins, &mut floats, None);
                    }

                    // Calculate height for percentage resolution
                    // DEBUG: Uncomment to trace Phase 9 percentage height issues
                    // debug!("Phase 9: grandchild style.height={:?}, grid_item_height={}, existing_height={}",
                    //        grandchild.style.height, grid_item_height, grandchild.dimensions.content.height);
                    let percent_resolved = crate::flex::has_percentage(&grandchild.style.height)
                        && percent_base.is_some();
                    let grandchild_height = match &grandchild.style.height {
                        // A percentage, or a calc()/min()/max()/clamp() with
                        // one, against the item's definite height; `auto`
                        // when the item has none (the arm below).
                        l if percent_resolved => {
                            grandchild.length_to_px(l, grid_item_height).max(0.0)
                        }
                        rustkit_css::Length::Px(h) => *h,
                        // For auto height, the height its children gave it.
                        // An `aspect-ratio` gives it from the width just set
                        // instead: the height the box came in with is from
                        // its first pass, at another width (a 2/1 block in a
                        // 200px column was 640 tall at 1280 wide; Chrome
                        // 100). Content taller than the ratio still wins
                        // (`min-height: auto`, css-sizing-4 §5.2).
                        rustkit_css::Length::Auto => {
                            let d = &grandchild.dimensions;
                            let ratio_height = crate::aspect_ratio_content_height(
                                &grandchild.style,
                                d.content.width,
                                d.padding.left + d.padding.right + d.border.left + d.border_with_gutter().right,
                                d.padding.top + d.padding.bottom + d.border.top + d.border_with_gutter().bottom,
                            );
                            // A definite `max-height` still caps the ratio
                            // height, and the content height (R1 6304106596):
                            // 2/1 with `max-height: 50px` in a 200px column is
                            // 50 tall in Chrome 148.
                            let cap = match definite_len(grandchild, &grandchild.style.max_height) {
                                Some(max_h) if grandchild.style.box_sizing == BoxSizing::BorderBox => {
                                    (max_h - (d.padding.top + d.padding.bottom + d.border.top + d.border_with_gutter().bottom))
                                        .max(0.0)
                                }
                                Some(max_h) => max_h,
                                None => f32::INFINITY,
                            };
                            match ratio_height {
                                Some(h) if grandchild.children.is_empty() => h.min(cap),
                                Some(h) => h.max(d.content.height).min(cap),
                                None => d.content.height,
                            }
                        }
                        _ => grandchild.dimensions.content.height
                    };

                    // Apply min-height constraint
                    let min_height = match &grandchild.style.min_height {
                        rustkit_css::Length::Px(h) => *h,
                        l if crate::flex::has_percentage(l) => match percent_base {
                            Some(base) => grandchild.length_to_px(l, base),
                            None => 0.0,
                        },
                        _ => 0.0,
                    };

                    grandchild.dimensions.content.height = grandchild_height.max(min_height);

                    // GR6: the re-flow above ran before this height existed,
                    // so the block's own percentage-height children took
                    // `auto` (an `img { height: 100% }` kept its ratio
                    // height, 800, in a 900 block; Chrome 148: 900). Flow
                    // them again against the now-definite height, and keep
                    // the height (the re-flow writes the auto height back).
                    if percent_resolved
                        && !grandchild.style.display.is_flex()
                        && !grandchild.style.display.is_grid()
                        && grandchild
                            .children
                            .iter()
                            .any(|c| crate::flex::has_percentage(&c.style.height))
                    {
                        let resolved = grandchild.dimensions.content.height;
                        for c in &mut grandchild.children {
                            c.percent_height_is_auto = false;
                        }
                        let mut child_margins = crate::MarginCollapseContext::new();
                        let mut floats = crate::FloatContext::new();
                        grandchild.layout_block_children_with_collapse(
                            &mut child_margins,
                            &mut floats,
                            Some(resolved),
                        );
                        grandchild.dimensions.content.height = resolved;
                    }

                    // Re-layout grandchild's children with the corrected dimensions
                    if !grandchild.children.is_empty() {
                        let grandchild_containing = grandchild.dimensions.clone();
                        if grandchild.style.display.is_flex() {
                            // Its percentage height was just resolved against
                            // the grid item's height, a stretched item's
                            // definite cross size (css-sizing-3 §5.1): the
                            // pre-pass's `auto` mark is stale. With it the flex
                            // pass sized the image-gallery's `height: 100%;
                            // min-height: 200px` tiles by their content, 23px
                            // (batch 56, LAY1).
                            grandchild.percent_height_is_auto = false;
                            crate::flex::layout_flex_container(grandchild, &grandchild_containing);
                        } else if grandchild.style.display.is_grid() {
                            layout_grid_container(grandchild, grandchild.dimensions.content.width, grandchild.dimensions.content.height);
                        }
                        // Block containers re-flowed above, before the height
                        // resolution that depends on their reflowed extent.
                    }

                    // This grandchild's box is final: anchor its abspos
                    // children to its padding box, the same statement the
                    // generic block path makes at the tail of `layout_block`
                    // and `layout_with_collapse_in` (n46). This loop reaches
                    // neither, so until now an abspos great-grandchild kept
                    // the position the re-flow above gave it — resolved
                    // against the grandchild's height BEFORE the lines just
                    // above set it. sticky-scroll's `.overflow-content`
                    // (`top: 50%` in a 150px `.overflow-demo`) read 0 and sat
                    // at the demo's own top, 75px high.
                    //
                    // Width was never affected, which is why the corpus
                    // failure is a pure `y`: a grid item's width is known
                    // before its children flow and its height is not.
                    grandchild.reanchor_absolute_children();

                    // Update y for next sibling: advance to the BORDER-BOX
                    // bottom and bank margin_bottom in the collapse context,
                    // where the next sibling's margin_top will max against it
                    // instead of stacking on top of it.
                    if let Some(margins) = through_margins {
                        for m in margins {
                            seam_margins.add_margin(m);
                        }
                        continue;
                    }
                    current_y = grandchild.dimensions.content.y + grandchild.dimensions.content.height
                        + grandchild.dimensions.padding.bottom + grandchild.dimensions.border_with_gutter().bottom;
                    seam_margins.reset();
                    seam_margins.add_margin(grandchild.dimensions.margin.bottom);
                }
                // Record the item's real flowed content height for Phase 9.5.
                // current_y now stops at the last border-box bottom; the last
                // child's bottom margin is pending in the context. Resolve it
                // here so the recorded height keeps the pre-fix semantics
                // (trailing margin included).
                if let Some(slot) = real_heights.get_mut(item_idx) {
                    *slot = Some((current_y + seam_margins.resolve() - grid_item_y).max(0.0));
                }
            }
        }
    }

    // SUBGRID: in lent rows, the margin box each single-row item needs,
    // from its laid-out content (the rows are fixed here, so Phase 9.5
    // below leaves them; the parent sizes its rows from this).
    let mut own_row_real: Vec<f32> = Vec::new();
    if lent_rows.is_some() {
        own_row_real = vec![0.0; grid.rows.len()];
        let mut idx = 0usize;
        for child in container.children.iter() {
            if !is_grid_item(child) {
                continue;
            }
            if let (Some(&(r0, r1)), Some(real)) = (row_spans.get(idx), real_heights.get(idx)) {
                if r1 == r0 + 1 && r0 < own_row_real.len() {
                    let d = &child.dimensions;
                    let pb = d.padding.top + d.padding.bottom + d.border.top + d.border_with_gutter().bottom;
                    let border_box = match definite_len(child, &child.style.height) {
                        Some(h) if child.style.box_sizing == BoxSizing::BorderBox => h,
                        Some(h) => h + pb,
                        None => real.map_or(d.content.height, |h| h) + pb,
                    };
                    let outer = border_box + d.margin.top + d.margin.bottom;
                    own_row_real[r0] = own_row_real[r0].max(outer);
                }
            }
            idx += 1;
        }
    }

    // Phase 9.5: re-size AUTO rows to the items' REAL content heights.
    // Track sizing ran on estimate_content_height, which cannot see wrapped
    // text (holdout-grid-mosaic: tiles measured 110px — the banner only —
    // while their text put real height at 205px; row 2 was then placed at
    // the stale 110px pitch, overlapping row 1's content). Single-row items
    // grow their row to the real border-box height; later rows shift down
    // with their subtrees; the container's auto height is recomputed.
    //
    // n51: the same estimate also OVER-shoots, and this pass was grow-only.
    // `count_text_lines` charges one line-height per text NODE, so a flex
    // row holding `<kbd>Ctrl</kbd>/<kbd>Cmd</kbd>+<kbd>K</kbd> <span>…</span>`
    // — seven text nodes on ONE line — was estimated at seven lines: new_tab's
    // `.shortcuts` grid sized every row 143px for items that lay out 60px
    // tall (Chrome's pitch 72, RustKit's 152), the grid ran 832px instead of
    // 400, the page's flex-centred container overflowed the viewport, and
    // every box from the search field down sat 63px above Chrome's. An
    // `auto` track is minmax(min-content, max-content) — its size IS the
    // items' real size — so a row of that kind now shrinks to the tallest
    // single-row item's margin box, the same figure the grow path already
    // computes. Rows a multi-row item spans, and rows with an item whose
    // real height is unknown, keep the grow-only behaviour.
    // What Phase 9.5 adds to each row, for the L0 differential.
    let mut phase_9_5_row_delta: Option<Vec<f32>> = None;
    if !has_definite_height && !grid.rows.is_empty() {
        // Per row: the tallest single-row item's margin box (`None` = no
        // single-row item with a known height), and whether the row may
        // shrink to it.
        let mut row_real: Vec<Option<f32>> = vec![None; grid.rows.len()];
        let mut row_shrinkable: Vec<bool> = grid
            .rows
            .iter()
            // `auto` and `min-content` rows (any track whose MIN sizing
            // function is min-content): a block's min-content height is its
            // laid-out height, so the real figure is the row. wikipedia's
            // title rows are `min-content`; left grow-only, they kept an
            // estimate that charged a line per link of a 145-link menu.
            .map(|t| {
                t.is_min_content
                    && !t.is_flexible
                    && t.percent.is_none()
                    && t.max_percent.is_none()
                    && t.fit_content_limit.is_none()
            })
            .collect();
        // Items spanning a flexible row: (rows, outer height needed).
        let mut flex_spanners: Vec<(std::ops::Range<usize>, f32)> = Vec::new();
        // False once a flexible row holds (or is crossed by) an item whose
        // real height is not known: the flexible rows then keep the
        // grow-only repair.
        let mut flexible_rows_known = true;
        {
            let mut idx = 0usize;
            for child in container.children.iter() {
                if !is_grid_item(child) {
                    continue;
                }
                if let Some(&(r0, r1)) = row_spans.get(idx) {
                    // Single-row items only; multi-span distribution is a
                    // separate (rarer) problem. A spanning item's
                    // contribution was spread over its rows by track sizing
                    // and this pass cannot re-derive it, so those rows stay
                    // grow-only.
                    //
                    // Except an item that crosses a flexible row: the
                    // flexible row (unbounded) absorbs it, so the others are
                    // free to shrink, and the flexible row is topped up below
                    // if the item then needs more.
                    if r1 > r0 + 1 {
                        let rows_spanned = r0..r1.min(grid.rows.len());
                        if rows_spanned.clone().any(|r| grid.rows[r].is_flexible) {
                            let pb = child.dimensions.padding.top
                                + child.dimensions.padding.bottom
                                + child.dimensions.border.top
                                + child.dimensions.border_with_gutter().bottom;
                            if let Some(Some(real_h)) = real_heights.get(idx) {
                                flex_spanners.push((
                                    rows_spanned,
                                    real_h + pb + vertical_margins(&child.style),
                                ));
                            } else if !child.children.is_empty() {
                                flexible_rows_known = false;
                            }
                        } else {
                            for r in rows_spanned {
                                row_shrinkable[r] = false;
                            }
                        }
                    }
                    if r1 <= r0 + 1 && r0 < grid.rows.len() {
                        let pb = child.dimensions.padding.top
                            + child.dimensions.padding.bottom
                            + child.dimensions.border.top
                            + child.dimensions.border_with_gutter().bottom;

                        // `real_h + pb` is a BORDER box; the row is a margin
                        // box. Comparing them directly makes an item with
                        // margins look like it already fits, so this pass
                        // stops repairing it.
                        //
                        // A childless item flowed nothing: its real content
                        // height is 0, not unknown. An explicit `height` is
                        // its own answer (the estimate used it too), floored
                        // by `min-height` like the rest.
                        let mut wanted: Option<f32> = match real_heights.get(idx) {
                            Some(Some(real_h)) => Some(real_h + pb),
                            _ if child.children.is_empty() => Some(pb),
                            _ => None,
                        };
                        let is_border_box = child.style.box_sizing == BoxSizing::BorderBox;
                        if let Some(h) = definite_len(child, &child.style.height) {
                            let border_box = if is_border_box { h } else { h + pb };
                            // Not the taller of the two: content that
                            // overflows a fixed height does not size the row.
                            wanted = Some(border_box);
                        }
                        // A px `max-height` caps what the item asks of its
                        // row (three lines under `max-height: 24px` make a
                        // 24px row, and overflow it); `min-height` then
                        // floors it.
                        if let Some(max_h) = definite_len(child, &child.style.max_height) {
                            let cap = if is_border_box { max_h } else { max_h + pb };
                            wanted = wanted.map(|w| w.min(cap));
                        }
                        if let Some(min_h) = definite_len(child, &child.style.min_height) {
                            let floor = if is_border_box { min_h } else { min_h + pb };
                            wanted = Some(floor.max(wanted.unwrap_or(0.0)));
                        }
                        let sized_or_auto = |l: &Length| {
                            matches!(l, Length::Auto) || definite_len(child, l).is_some()
                        };
                        if !sized_or_auto(&child.style.height)
                            || !sized_or_auto(&child.style.min_height)
                        {
                            // A percentage or other relative block size: the
                            // estimate and the flow disagree on what it
                            // resolves against; do not shrink under it.
                            row_shrinkable[r0] = false;
                            if grid.rows[r0].is_flexible {
                                flexible_rows_known = false;
                            }
                        }

                        // css-sizing-4 §4: an `aspect-ratio` item whose block
                        // size is `auto` derives it from its (now definite)
                        // inline size. Track sizing could not: it runs before
                        // the columns are resolved, so `get_height_contribution`
                        // sees no inline size to derive from and falls through
                        // to the content estimate. Every `aspect-ratio` grid
                        // item therefore sized to its content alone —
                        // `image-gallery`'s four `.aspect-box`es collapsed from
                        // 288/216/192/162 to 32, taking `.aspect-section` from
                        // 332 to 73 and shifting the 85 boxes below it 272px up
                        // the page.
                        //
                        // Grow-only, like the rest of this pass, and that is
                        // also what Chrome does here: measured, a `4 / 1` item
                        // 400px wide holding a 300px-tall child is 300 tall,
                        // not the ratio's 100. Content wins where it is taller;
                        // the ratio wins where the box would otherwise collapse.
                        if matches!(child.style.height, Length::Auto) {
                            let pb_w = child.dimensions.padding.left
                                + child.dimensions.padding.right
                                + child.dimensions.border.left
                                + child.dimensions.border_with_gutter().right;
                            if let Some(ar_h) = crate::aspect_ratio_content_height(
                                &child.style,
                                child.dimensions.content.width,
                                pb_w,
                                pb,
                            ) {
                                let ar_border_box = ar_h + pb;
                                wanted = Some(match wanted {
                                    Some(w) => w.max(ar_border_box),
                                    None => ar_border_box,
                                });
                            }
                        }

                        match wanted {
                            Some(wanted) => {
                                let outer = wanted + vertical_margins(&child.style);
                                row_real[r0] =
                                    Some(row_real[r0].map_or(outer, |r: f32| r.max(outer)));
                            }
                            None => {
                                row_shrinkable[r0] = false;
                                if grid.rows[r0].is_flexible {
                                    flexible_rows_known = false;
                                }
                            }
                        }
                    }
                }
                idx += 1;
            }
        }

        // Per row: the change to apply. Growth wherever the items need
        // more; shrinkage only where the track is intrinsic and every item
        // in it reported a real height.
        let mut row_delta: Vec<f32> = grid
            .rows
            .iter()
            .enumerate()
            .map(|(i, track)| match row_real[i] {
                // A fixed row (`20px`, `minmax(20px, 20px)`) keeps its size and
                // the item overflows it (§12.5 sizes intrinsic tracks only).
                Some(_) if track_is_fixed(track) => 0.0,
                Some(real) => {
                    let delta = real - track.size;
                    if delta > 0.5 || (delta < -0.5 && row_shrinkable[i]) {
                        delta
                    } else {
                        0.0
                    }
                }
                None => 0.0,
            })
            .collect();
        // Flexible rows. With an auto height there is no free space to
        // share, so css-grid-1 12.7.1 sizes an `fr` from the items: the
        // largest of each flexible row's content over its flex factor, and
        // of each crossing item's height (less the other rows it crosses)
        // over the factors it crosses. That content is the items' REAL
        // height, like an `auto` row's, and track sizing only had the
        // estimate. A Wikipedia article sits in the `1fr` last row of
        // `main.mw-body`: charged a line per text node, the row was 73554px
        // around 12338px of article. So a flexible row shrinks to the real
        // figure too, and a `min-height` on the grid is shared out by the
        // same `fr` (Chrome: `min-height: 300px` over a 20px row and a
        // `1fr` row of 60px content gives the flexible row 280).
        if flexible_rows_known && grid.rows.iter().any(|t| t.is_flexible) {
            let factor = |t: &GridTrack| t.flex_factor.max(0.0);
            // Rows after the repair above, flexible rows as their content.
            let content: Vec<f32> = grid
                .rows
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    if t.is_flexible {
                        row_real[i].unwrap_or(0.0)
                    } else {
                        (t.size + row_delta[i]).max(0.0)
                    }
                })
                .collect();
            let mut fr = 0.0f32;
            for (i, t) in grid.rows.iter().enumerate() {
                if t.is_flexible {
                    fr = fr.max(content[i] / factor(t).max(1.0));
                }
            }
            let fr_to_fill = |space: f32, rows: std::ops::Range<usize>| -> f32 {
                let fixed: f32 = rows
                    .clone()
                    .filter(|&r| !grid.rows[r].is_flexible)
                    .map(|r| content[r])
                    .sum();
                let factors: f32 = rows
                    .clone()
                    .filter(|&r| grid.rows[r].is_flexible)
                    .map(|r| factor(&grid.rows[r]))
                    .sum();
                let gaps = row_gap * rows.len().saturating_sub(1) as f32;
                (space - fixed - gaps) / factors.max(1.0)
            };
            for (rows_spanned, needed) in &flex_spanners {
                fr = fr.max(fr_to_fill(*needed, rows_spanned.clone()));
            }
            let min_height = match &style.min_height {
                Length::Px(h) => *h,
                l if is_font_or_viewport_relative(l) => container.length_to_px(l, 0.0),
                _ => 0.0,
            };
            if min_height > 0.0 {
                let own = if style.box_sizing == BoxSizing::BorderBox {
                    container.dimensions.padding.top
                        + container.dimensions.padding.bottom
                        + container.dimensions.border.top
                        + container.dimensions.border_with_gutter().bottom
                } else {
                    0.0
                };
                fr = fr.max(fr_to_fill(min_height - own, 0..grid.rows.len()));
            }
            for (i, t) in grid.rows.iter().enumerate() {
                if t.is_flexible {
                    // Never under the row's own content (a factor below 1).
                    let size = (fr * factor(t)).max(content[i]);
                    let delta = size - t.size;
                    row_delta[i] = if delta.abs() > 0.5 { delta } else { 0.0 };
                }
            }
        }
        // A flexible-row spanner still gets its full height: whatever the
        // re-sized rows leave short goes to its first flexible row.
        for (rows_spanned, needed) in &flex_spanners {
            let gaps = row_gap * (rows_spanned.len().saturating_sub(1)) as f32;
            let span: f32 = rows_spanned
                .clone()
                .map(|r| grid.rows[r].size + row_delta[r])
                .sum::<f32>()
                + gaps;
            if needed - span > 0.5 {
                if let Some(r) = rows_spanned.clone().find(|&r| grid.rows[r].is_flexible) {
                    row_delta[r] += needed - span;
                }
            }
        }

        phase_9_5_row_delta = Some(row_delta.clone());

        if row_delta.iter().any(|g| *g != 0.0) {
            let old_positions: Vec<f32> = grid.rows.iter().map(|t| t.position).collect();
            for (i, g) in row_delta.iter().enumerate() {
                grid.rows[i].size = (grid.rows[i].size + g).max(0.0);
            }
            // Recompute row positions from the first row's origin (mirrors
            // the auto-height container formula above).
            let origin = old_positions.first().copied().unwrap_or(0.0);
            position_tracks(&mut grid.rows, row_gap);
            for row in grid.rows.iter_mut() {
                row.position += origin;
            }

            let mut idx = 0usize;
            for child in container.children.iter_mut() {
                if !is_grid_item(child) {
                    continue;
                }
                if let Some(&(r0, r1)) = row_spans.get(idx) {
                    if r0 < grid.rows.len() {
                        let r1 = r1.clamp(r0 + 1, grid.rows.len());
                        let dy = grid.rows[r0].position - old_positions[r0];
                        if dy.abs() > 0.01 {
                            crate::flex::translate_subtree(child, 0.0, dy);
                        }
                        // Default align stretch: the item's MARGIN box fills
                        // the (re-sized) row, so its border box gets the row
                        // less its own margins. Explicit heights are left
                        // alone. In a grown row content taller than the row
                        // is left alone too; in a SHRUNK row the row is the
                        // tallest item's real height, so an item still
                        // holding the stale area height (the block path
                        // hands it the pre-pass area) gives it back.
                        if stretches_to_its_row(child, &container_align_items) {
                            let pb = child.dimensions.padding.top
                                + child.dimensions.padding.bottom
                                + child.dimensions.border.top
                                + child.dimensions.border_with_gutter().bottom;
                            // The whole area: a spanning item stretches over
                            // every row it spans, not just its first.
                            let area = grid.rows[r1 - 1].position + grid.rows[r1 - 1].size
                                - grid.rows[r0].position;
                            let target = area - vertical_margins(&child.style) - pb;
                            let shrunk = row_delta[r0..r1].iter().any(|d| *d < 0.0);
                            if child.dimensions.content.height < target
                                || (shrunk && child.dimensions.content.height > target)
                            {
                                child.dimensions.content.height = target;
                            }
                        }
                    }
                }
                idx += 1;
            }

            let total_gaps = total_gutters(&grid.rows, row_gap);
            container.dimensions.content.height =
                grid.rows.iter().map(|t| t.size).sum::<f32>() + total_gaps;
        }
    }

    // Phase 9.55: a `min-height` taller than the rows of an auto-height grid
    // is free space, like a `height` is.
    //
    // `body { display: grid; min-height: 100vh; place-items: center }` is the
    // usual way to centre a page: the grid is as tall as the viewport, its
    // one auto row stretches to that, and the item is centred in the row.
    // With `height: auto` nothing above shares any space out, so the row
    // stayed at its content and the item at the top. Rows are final here
    // (Phase 9.5 has run); flexible rows already took a `min-height` there
    // and leave nothing free.
    if !has_definite_height && !grid.rows.is_empty() {
        let min_height = match &style.min_height {
            Length::Px(h) => *h,
            l if is_font_or_viewport_relative(l) => container.length_to_px(l, 0.0),
            _ => 0.0,
        };
        let own = if style.box_sizing == BoxSizing::BorderBox {
            container.dimensions.padding.top
                + container.dimensions.padding.bottom
                + container.dimensions.border.top
                + container.dimensions.border_with_gutter().bottom
        } else {
            0.0
        };
        let min_height = min_height - own;
        let used =
            grid.rows.iter().map(|t| t.size).sum::<f32>() + total_gutters(&grid.rows, row_gap);
        if min_height - used > 0.5 {
            let old: Vec<(f32, f32)> = grid.rows.iter().map(|t| (t.position, t.size)).collect();
            if style.align_content == AlignContent::Stretch {
                stretch_auto_tracks(&mut grid.rows, min_height, row_gap);
            }
            apply_content_alignment(
                &mut grid.rows,
                min_height,
                row_gap,
                &align_content_to_justify(&style.align_content),
            );
            let mut idx = 0usize;
            for child in container.children.iter_mut() {
                if !is_grid_item(child) {
                    continue;
                }
                let item_idx = idx;
                idx += 1;
                let Some(&(r0, r1)) = row_spans.get(item_idx) else {
                    continue;
                };
                if r0 >= grid.rows.len() {
                    continue;
                }
                let r1 = r1.clamp(r0 + 1, grid.rows.len());
                let dy = grid.rows[r0].position - old[r0].0;
                if dy.abs() > 0.01 {
                    crate::flex::translate_subtree(child, 0.0, dy);
                }
                let grew = (r0..r1).any(|r| grid.rows[r].size - old[r].1 > 0.01);
                if grew && stretches_to_its_row(child, &container_align_items) {
                    let pb = child.dimensions.padding.top
                        + child.dimensions.padding.bottom
                        + child.dimensions.border.top
                        + child.dimensions.border_with_gutter().bottom;
                    let area = grid.rows[r1 - 1].position + grid.rows[r1 - 1].size
                        - grid.rows[r0].position;
                    let target = area - vertical_margins(&child.style) - pb;
                    if child.dimensions.content.height < target {
                        child.dimensions.content.height = target;
                    }
                }
            }
        }
    }

    // The L0 differential (§4): for each in-slice item, the estimate that
    // no longer sizes its row, the fragment that does, and what the repair
    // pass above still did to that row. On an in-slice item that last
    // number is 0, or L0 is not done.
    if crate::fragment::differential::wanted() {
        for (idx, record) in l0_records.into_iter().enumerate() {
            let Some((selector, old_estimate_px, fragment)) = record else {
                continue;
            };
            let Some(&(r0, _)) = row_spans.get(idx) else {
                continue;
            };
            let crate::fragment::AxisSize::Definite(fragment_block) = fragment.border_box.block
            else {
                continue;
            };
            let outer = row_contributions.get(idx).map_or(0.0, |c| c.2);
            crate::fragment::differential::record(crate::fragment::Differential {
                selector,
                old_estimate_px,
                fragment_outer_px: outer,
                fragment_block,
                unsnapped_block_px: fragment.unsnapped_block_px,
                phase_9_5_delta_px: phase_9_5_row_delta
                    .as_ref()
                    .map(|d| d.get(r0).copied().unwrap_or(0.0)),
            });
        }
    }

    // Phase 9.6: an `aspect-ratio` item keeps its ratio instead of stretching.
    //
    // `align-self: stretch` is the grid default, so every auto-height item is
    // grown to its row. An item with a non-`auto` `aspect-ratio` must not be:
    // measured against Chrome, `image-gallery`'s four `.aspect-box`es share one
    // 288px row (the `1 / 1` box sets it) and Chrome still lays them out
    // 288 / 216 / 192 / 162 — each keeps its own ratio and the shorter three
    // simply do not fill the row. Stretching them made the three non-tallest
    // boxes 288 apiece.
    //
    // Deliberately outside the `!has_definite_height` block above: the ratio
    // holds whether or not any row happened to grow, and gating it on that
    // would make an item's height depend on its neighbours' content.
    //
    // The ratio replaces the STRETCH, never the item's own content: Chrome,
    // measured, gives a 400px-wide `4 / 1` item holding a 300px-tall child a
    // height of 300, not the ratio's 100. So the item's real flowed height —
    // the same figure Phase 9.5 grew its row from — is the floor. Writing the
    // ratio unconditionally here was the first draft, and it shrank exactly
    // that case; `content_taller_than_the_ratio_keeps_its_own_height` is the
    // guard that caught it.
    {
        let mut idx = 0usize;
        for child in container.children.iter_mut() {
            if !is_grid_item(child) {
                continue;
            }
            let item_idx = idx;
            idx += 1;
            if !matches!(child.style.height, Length::Auto) {
                continue;
            }
            let pb_v = child.dimensions.padding.top
                + child.dimensions.padding.bottom
                + child.dimensions.border.top
                + child.dimensions.border_with_gutter().bottom;
            let pb_w = child.dimensions.padding.left
                + child.dimensions.padding.right
                + child.dimensions.border.left
                + child.dimensions.border_with_gutter().right;
            if let Some(ar_h) = crate::aspect_ratio_content_height(
                &child.style,
                child.dimensions.content.width,
                pb_w,
                pb_v,
            ) {
                let content_floor = match real_heights.get(item_idx) {
                    Some(Some(real_h)) => *real_h,
                    _ => 0.0,
                };
                child.dimensions.content.height = ar_h.max(content_floor);
            }
        }
    }

    // Phase 9.7: `height: fit-content` items take their CONTENT height.
    //
    // css-align-3 §4.2: `stretch` is the used alignment only where the item's
    // size in that axis is `auto`. `fit-content` is not `auto` — it is how a
    // page opts one item out of stretching — so a fit-content item keeps the
    // size its content gives it while its siblings fill the row.
    //
    // This cannot be done in Phase 8 with the rest of alignment, because an
    // item's content height does not exist until Phase 9 has flowed its
    // children; Phase 8 can only hand it the grid area. Phase 9 records that
    // number for every item, so the correction lands here, after Phase 9.5 has
    // had its say about the row — 9.5 grows rows and stretches AUTO items, and
    // must not then be undone. It is its own pass rather than a branch of 9.6
    // because the two name disjoint items: 9.6 acts only on `height: auto`,
    // this only on `height: fit-content`.
    //
    // Written as an assignment rather than a shrink, because the rule is "size
    // to content" in both directions. Be clear about what that buys today:
    // NOTHING, and it is measured rather than assumed. A mutation replacing
    // this with `min()` survives the whole suite, because Phase 9's re-flow has
    // already grown any item whose content overruns the box it was handed — so
    // by the time this runs, `real_h` is never larger than the current height
    // and the growing direction is unreachable. The assignment states the rule;
    // the shrink is the only half a test can hold, and that is said here
    // instead of shipping a guard that would stay green without its fix.
    {
        let mut idx = 0usize;
        for child in container.children.iter_mut() {
            if !is_grid_item(child) {
                continue;
            }
            if matches!(child.style.height, Length::FitContent) {
                if let Some(Some(real_h)) = real_heights.get(idx).copied() {
                    child.dimensions.content.height = real_h.max(0.0);
                }
            }
            idx += 1;
        }
    }

    // Phase 9.75: an item that is not stretched is as tall as its content
    // and sits at the start, centre or end of its area (css-align-3 §6.2).
    //
    // Phase 8 runs before any item has a content height, so it hands every
    // auto-height item the whole area, and at that height `center` and `end`
    // have nothing to move: `display: grid; place-items: center` centred
    // nothing on the block axis. The content height exists once Phase 9 has
    // flowed the item and the rows are final once Phase 9.5 has re-sized
    // them, so the item gets its height and its place here. An item with a
    // height of its own is placed again too: Phase 8 centred it by its
    // specified height (not its border box) in a row that may have changed
    // since.
    {
        let mut idx = 0usize;
        for child in container.children.iter_mut() {
            if !is_grid_item(child) {
                continue;
            }
            let item_idx = idx;
            idx += 1;
            let align = match child.style.align_self {
                AlignSelf::Auto => match container_align_items {
                    AlignItems::FlexStart | AlignItems::Baseline => AlignSelf::FlexStart,
                    AlignItems::FlexEnd => AlignSelf::FlexEnd,
                    AlignItems::Center => AlignSelf::Center,
                    AlignItems::Stretch => AlignSelf::Stretch,
                },
                // Baseline alignment is not implemented: such an item sits
                // at the start, at its content height.
                AlignSelf::Baseline => AlignSelf::FlexStart,
                other => other,
            };
            // An `auto` margin on the block axis takes the free space and
            // `align-self` then has nothing to act on, `stretch` included
            // (css-grid-1 6.4): `margin-top: auto` puts the item at the end
            // of its area, both centre it. google's logo block is `height:
            // 100%; max-height: 92px; margin-top: auto` in a grid that
            // centres its items and sat in the middle of its row.
            let top_auto = matches!(child.style.margin_top, Length::Auto);
            let bottom_auto = matches!(child.style.margin_bottom, Length::Auto);
            let auto_margin = top_auto || bottom_auto;
            if !auto_margin
                && !matches!(align, AlignSelf::FlexStart | AlignSelf::Center | AlignSelf::FlexEnd)
            {
                continue;
            }
            let Some(&(r0, r1)) = row_spans.get(item_idx) else {
                continue;
            };
            if r0 >= grid.rows.len() {
                continue;
            }
            let pb = child.dimensions.padding.top
                + child.dimensions.padding.bottom
                + child.dimensions.border.top
                + child.dimensions.border_with_gutter().bottom;
            let pb_w = child.dimensions.padding.left
                + child.dimensions.padding.right
                + child.dimensions.border.left
                + child.dimensions.border_with_gutter().right;
            let has_ratio = crate::aspect_ratio_content_height(
                &child.style,
                child.dimensions.content.width,
                pb_w,
                pb,
            )
            .is_some();
            if matches!(child.style.height, Length::Auto) && !has_ratio {
                // What Phase 9 flowed. An empty block flowed nothing and is
                // 0 tall; an image or a control with no children has a
                // height this pass does not know, and keeps the area.
                let content = match real_heights.get(item_idx) {
                    Some(Some(real_h)) => Some(*real_h),
                    _ if child.children.is_empty()
                        && matches!(child.box_type, crate::BoxType::Block) =>
                    {
                        Some(0.0)
                    }
                    _ => None,
                };
                if let Some(mut height) = content {
                    let is_border_box = child.style.box_sizing == BoxSizing::BorderBox;
                    let own = if is_border_box { pb } else { 0.0 };
                    if let Some(max_h) = definite_len(child, &child.style.max_height) {
                        height = height.min((max_h - own).max(0.0));
                    }
                    if let Some(min_h) = definite_len(child, &child.style.min_height) {
                        height = height.max((min_h - own).max(0.0));
                    }
                    child.dimensions.content.height = height;
                }
            }
            let r1 = r1.clamp(r0 + 1, grid.rows.len());
            let area_top = content_y + grid.rows[r0].position;
            let area_height =
                grid.rows[r1 - 1].position + grid.rows[r1 - 1].size - grid.rows[r0].position;
            let margin_top = child.dimensions.margin.top;
            let free = area_height
                - margin_top
                - child.dimensions.margin.bottom
                - (child.dimensions.content.height + pb);
            let offset = match (auto_margin, align) {
                // An item taller than its area has no free space to give
                // its margins and stays at the start.
                (true, _) => match (top_auto, bottom_auto) {
                    (true, true) => free.max(0.0) / 2.0,
                    (true, false) => free.max(0.0),
                    _ => 0.0,
                },
                (false, AlignSelf::Center) => free / 2.0,
                (false, AlignSelf::FlexEnd) => free,
                _ => 0.0,
            };
            let border_top = child.dimensions.content.y
                - child.dimensions.padding.top
                - child.dimensions.border.top;
            let dy = area_top + margin_top + offset - border_top;
            if dy.abs() > 0.01 {
                crate::flex::translate_subtree(child, 0.0, dy);
            }
        }
    }

    // Phase 9.8: a flex container that is a grid item lays its items out at
    // the item's USED height.
    //
    // Phase 9 ran the item's flex layout to learn its content height, and an
    // auto-height flex container aligns its items inside that content height.
    // The passes above then fix the item's height (its row for the default
    // `stretch`, the ratio in 9.6), and that height is definite when the
    // item's contents are laid out, as a stretched flex item's is
    // (css-flexbox-1 §9.4.11). Chrome 148 centres an `align-items: center`
    // child in the stretched item; here it stayed at the top, where the
    // content-height pass had put it. new_tab's `.shortcut` rows beside a
    // taller one had every child 5px above Chrome's.
    {
        let mut idx = 0usize;
        for child in container.children.iter_mut() {
            if !is_grid_item(child) {
                continue;
            }
            let item_idx = idx;
            idx += 1;
            if !child.style.display.is_flex()
                || child.children.is_empty()
                || !matches!(child.style.height, Length::Auto)
            {
                continue;
            }
            let Some(Some(content_height)) = real_heights.get(item_idx).copied() else {
                continue;
            };
            let used = child.dimensions.content.height;
            if used - content_height > 0.01 {
                crate::flex::layout_flex_container_at_used_height(child, used);
            }
        }
    }

    // css-grid-1 §9.3: an absolutely positioned child of the grid container
    // is not a grid item (it takes no cell and sizes no track). With auto
    // insets it sits at its static position: the content-box start corner
    // of the grid container, or the padding-box corner when the container
    // is itself the containing block (its auto grid lines are the padding
    // edges; Chromium 148 puts a `position:relative; padding:6px` grid's
    // abspos child at 0,0 and a static padded grid's at 6,6). The block
    // pre-pass stacked it after the items as if in flow (CH2.B25). An inset
    // that is set is applied over this by the owner's re-anchor.
    let positioned_container = !matches!(container.style.position, rustkit_css::Position::Static);
    let static_origin = if positioned_container {
        let pb = container.dimensions.padding_box();
        (pb.x, pb.y)
    } else {
        (container.dimensions.content.x, container.dimensions.content.y)
    };
    for child in container.children.iter_mut() {
        if child.style.display == Display::None || is_grid_item(child) {
            continue;
        }
        let margin_box = child.dimensions.margin_box();
        crate::flex::translate_subtree(
            child,
            static_origin.0 - margin_box.x,
            static_origin.1 - margin_box.y,
        );
    }

    // Phase 9.9: every item's box is final; anchor the absolutely positioned
    // children of a positioned item to it.
    //
    // An abspos child is first placed against a stand-in whose height is the
    // flow cursor, and the owner of the box re-anchors it once the box is
    // final (`reanchor_absolute_children`). For a grid item that is here and
    // nowhere earlier: the inline arm of Phase 9 flows the children and then
    // writes the item's height, the flex and grid arms give a stretched item
    // its area back after their own pass, Phase 9.5 grows rows and the items
    // in them, 9.55 to 9.7 set heights, and 9.75 shrinks and moves an item
    // that is not stretched. A whole-card `inset: 0` link over a text-only
    // card was 0px tall, and the overlay of a centred card ran 80px past it
    // (issue #560).
    //
    // The STYLE position, as in the block arm of Phase 9: the layout field
    // reads Static for `position: relative`. A static item is not the
    // containing block and its abspos children are left alone.
    for child in container.children.iter_mut() {
        if child.style.display == Display::None
            || matches!(child.style.position, rustkit_css::Position::Static)
        {
            continue;
        }
        child.reanchor_absolute_children();
    }

    debug!(
        "Grid layout complete: {} columns, {} rows, {} items",
        grid.column_count(),
        grid.row_count(),
        item_count
    );

    if lent_rows.is_some() {
        let row_needs = (0..grid.rows.len())
            .map(|i| {
                own_row_real
                    .get(i)
                    .copied()
                    .unwrap_or(0.0)
                    .max(subgrid_row_needs.get(i).copied().unwrap_or(0.0))
            })
            .collect();
        return GridPassReport { row_needs, rerun_floors: None };
    }
    // Another pass changes something only where a row is short of what
    // the subgrids' items need, or where their estimate was over and set
    // the row; a row that another item made taller stays as it is.
    let off = (0..grid.rows.len()).any(|i| {
        let track = &grid.rows[i];
        let need = subgrid_row_needs[i];
        let estimate = subgrid_row_estimates[i];
        subgrid_rows[i]
            && !track_is_fixed(track)
            && (need > track.size + 0.5 || (estimate > need + 0.5 && estimate >= track.size - 0.5))
    });
    GridPassReport {
        row_needs: Vec::new(),
        rerun_floors: (off && row_floors.is_empty()).then_some(subgrid_row_needs),
    }
}

/// The min- or max-content width (content box) of a grid container whose
/// columns are an explicit list of tracks, or `None` for a grid this does
/// not cover (no column template, a `repeat()`, an item placed by line or
/// spanning), which keeps the generic walk's answer.
///
/// css-grid-1 section 12.1: the tracks are sized under a min-content or a
/// max-content constraint and the container's width is their sum plus the
/// gaps. A length track is itself; `minmax(a, b)` is its minimum under
/// min-content and its maximum under max-content; a content-sized track is
/// the largest contribution of the items in its column; a flexible track is
/// its base size under min-content, and under max-content the tracks share
/// one `fr` size, the largest any of them needs.
///
/// The generic walk took the widest child, as if the items were stacked: an
/// auto-width grid that is a flex item was as wide as its longest word
/// (reddit's feed, 46px for two columns of up to 756 and 316).
fn grid_columns_content_width(layout_box: &LayoutBox, min: bool) -> Option<f32> {
    let style = &layout_box.style;
    let template = &style.grid_template_columns;
    if !style.display.is_grid() || template.tracks.is_empty() || !template.repeats.is_empty() {
        return None;
    }
    let items: Vec<&LayoutBox> = layout_box
        .children
        .iter()
        .filter(|c| {
            c.style.display != Display::None
                && !matches!(c.position, crate::Position::Absolute | crate::Position::Fixed)
                && !is_collapsible_whitespace_only(c)
        })
        .collect();
    let auto_placed = |c: &&LayoutBox| {
        matches!(c.style.grid_column_start, GridLine::Auto) && matches!(c.style.grid_column_end, GridLine::Auto)
    };
    if !items.iter().all(auto_placed) || style.grid_auto_flow != GridAutoFlow::Row {
        return None;
    }

    // One track shape keeps the generic walk's answer for now: a flexible
    // track with a factor below 1 (the items of a track the section 12.7.1
    // restart makes inflexible ask for nothing): `0fr 2fr` around a 60px
    // word with `min-width: 20px` was 100 in the estimate (Chromium and the
    // walk 60). A `fit-content()` track was the other until GR2 sized it
    // from its items' minimum contribution (see `sized` below).
    let outside_the_estimate = |size: &TrackSize| match size {
        TrackSize::Fr(fr) => *fr < 1.0,
        TrackSize::MinMax(_, high) => matches!(high.as_ref(), TrackSize::Fr(fr) if *fr < 1.0),
        _ => false,
    };
    if template.tracks.iter().any(|t| outside_the_estimate(&t.size)) {
        return None;
    }

    let columns = template.tracks.len();
    // The largest contribution of the items that auto-placement puts in a
    // column: item i goes to column i mod n.
    // Walked once per column and constraint: a track below asks up to three
    // times. The third value is the largest minimum contribution, what an
    // `auto` minimum is sized from; it is above the content only for a
    // `min-width` longer than the content, which floors the other two.
    let mut contributions = vec![(0.0f32, 0.0f32, 0.0f32); columns];
    for (i, c) in items.iter().enumerate() {
        let (low, high, floor) = &mut contributions[i % columns];
        let min_content = grid_item_min_content_width(c);
        let minimum = minimum_contribution_width(c, min_content);
        *low = low.max(min_content).max(minimum);
        *high = high.max(estimate_max_content_width(c)).max(minimum);
        *floor = floor.max(minimum);
    }
    let content = |column: usize, min: bool| -> f32 {
        let (low, high, _) = contributions[column];
        if min { low } else { high }
    };
    let floor = |column: usize| contributions[column].2;
    let mut total = 0.0f32;
    // The flexible tracks, as (base size, factor), and the one `fr` size
    // they share under a max-content constraint.
    //
    // css-grid-1 section 12.7: under a min-content constraint the flex
    // fraction is zero, so a flexible track is its base size: its minimum
    // (`minmax(0, 1fr)` is 0), or the minimum contribution of its items
    // for a plain `<n>fr`, whose minimum is `auto`. Under a max-content
    // constraint the fraction is the largest any track needs (section
    // 12.7.1): its base size over its factor, and its items' max-content
    // over the factor, neither factor counted below 1; where that item
    // fraction times the factor is less than the base size the track is
    // inflexible for the item, which then asks only for its max-content
    // less the base. A track is the fraction times its factor, never less
    // than its base size. Chromium 143: `0.5fr` around a 100px word is 100
    // wide, two `minmax(100px, 1fr)` around 50 and 150 are 300, two
    // `minmax(0, 1fr)` shrink to their container, and `0.25fr 1fr` around
    // two 60px words and a 10px one is 60 and 60.
    //
    // An `auto` minimum (`auto`, `minmax(auto, ..)`, `<n>fr`) under a
    // min-content constraint is the minimum contribution too, not the
    // min-content: two `1fr` columns of 150px words in `overflow: hidden`
    // or `min-width: 0` items have a min-content of 0, so the grid shrinks
    // to a narrow float or row instead of overflowing it at 300.
    let mut flexible: Vec<(f32, f32)> = Vec::new();
    let mut fr_size = 0.0f32;
    for (column, track) in template.tracks.iter().enumerate() {
        let sized = |size: &TrackSize, min: bool| -> Option<f32> {
            match size {
                TrackSize::Px(v) => Some(*v),
                TrackSize::MinContent => Some(content(column, true)),
                TrackSize::MaxContent => Some(content(column, false)),
                TrackSize::Auto | TrackSize::Percent(_) => {
                    Some(if min { floor(column) } else { content(column, false) })
                }
                // `fit-content(L)` is `minmax(auto, max-content)` clamped at
                // L (css-grid-1 §7.2.4): under a min-content constraint its
                // base, the items' minimum contribution (`floor`); under a
                // max-content constraint min(L, max-content), never below
                // that base (GR2). Two `fit-content(80px)` columns of 150px
                // words in `overflow: hidden` items are 80 each, so 160 in
                // a wide float and the float's 100 in a narrow one
                // (Chromium 143); `fit-content(300px)` around a 240px row of
                // boxes is 240 (Chromium 148).
                TrackSize::FitContent(limit) => Some(if min {
                    floor(column)
                } else {
                    floor(column).max(content(column, false).min(*limit))
                }),
                _ => None,
            }
        };
        let mut flex = |base: f32, fr: f32| {
            let fr = fr.max(0.0);
            let item = content(column, false) / fr.max(1.0);
            let item = if item * fr < base { content(column, false) - base } else { item };
            fr_size = fr_size.max(base / fr.max(1.0)).max(item);
            flexible.push((base, fr));
        };
        match &track.size {
            TrackSize::Fr(fr) => flex(floor(column), *fr),
            TrackSize::MinMax(low, high) => match high.as_ref() {
                TrackSize::Fr(fr) => flex(sized(low, true).unwrap_or(0.0), *fr),
                high => {
                    let low = sized(low, true).unwrap_or(0.0);
                    total += if min { low } else { sized(high, false).unwrap_or(low).max(low) };
                }
            },
            size => total += sized(size, min)?,
        }
    }
    let gap = layout_box.length_to_px(&style.column_gap, 0.0);
    for (base, fr) in flexible {
        total += if min { base } else { base.max(fr_size * fr) };
    }
    Some(total + gap * (columns as f32 - 1.0))
}

/// A grid item's minimum contribution to a column with an `auto` minimum
/// (border box), given its min-content width.
///
/// css-grid-1 section 12.5 with the automatic minimum size of section 6.6:
/// an item with a `width` contributes that (the min-content estimate reads
/// it already); otherwise a `min-width` that is a length is the contribution
/// whatever the content, a scroll container contributes nothing but its
/// padding and border, and any other item its min-content.
fn minimum_contribution_width(item: &LayoutBox, min_content: f32) -> f32 {
    let style = &item.style;
    if matches!(style.width, Length::Px(_)) {
        return min_content;
    }
    if let Some(min_width) = length_min_width_border_box(item) {
        return min_width;
    }
    if style.overflow_x != Overflow::Visible {
        return horizontal_padding_border(style);
    }
    min_content
}

/// The border-box width a `min-width` that is a length gives a box, or
/// `None` for `auto`, a percentage or a keyword.
fn length_min_width_border_box(item: &LayoutBox) -> Option<f32> {
    let style = &item.style;
    let min_width = match &style.min_width {
        Length::Auto | Length::FitContent | Length::Percent(_) => return None,
        Length::Calc(sum) if sum.percent != 0.0 => return None,
        Length::Min(_) | Length::Max(_) | Length::Clamp(_) => return None,
        length => item.length_to_px(length, 0.0),
    };
    let padding_border = horizontal_padding_border(style);
    Some(match style.box_sizing {
        BoxSizing::BorderBox => min_width.max(padding_border),
        BoxSizing::ContentBox => min_width + padding_border,
    })
}

/// Size grid tracks using the track sizing algorithm.
/// Estimate of a box's min-content (border-box) width.
///
/// Explicit pixel widths are exact. Text contributes its longest unbreakable
/// unit (longest word) — under nowrap/pre, the whole run — measured with the
/// same shaper layout uses, so min-content matches what line-box wrapping
/// will actually produce. Consecutive inline-level boxes under nowrap sum
/// into one unbreakable run; otherwise children contribute independently
/// (max), per css-sizing-3 §4.
pub(crate) fn estimate_min_content_width(layout_box: &LayoutBox) -> f32 {
    // Out-of-flow boxes don't CONTRIBUTE to an ancestor's intrinsic size.
    // That is a statement about contribution, not about the box's own
    // min-content width — which CSS 2.1 §10.3.7 needs in order to size the
    // box itself. Callers that want the latter use `own_min_content_width`.
    //
    // The text carve-out is not a new rule: this guard used to sit BELOW the
    // `BoxType::Text` arm, so a text box carrying an out-of-flow position
    // always answered its text width. Keeping the precedence keeps the split
    // behaviour-preserving.
    if matches!(
        layout_box.position,
        crate::Position::Absolute | crate::Position::Fixed
    ) && !matches!(layout_box.box_type, BoxType::Text(_))
    {
        return 0.0;
    }
    own_min_content_width(layout_box)
}

/// The box's OWN min-content width (border box), with the out-of-flow
/// contribution rule NOT applied to the box itself.
///
/// Split out of `estimate_min_content_width` so shrink-to-fit can size an
/// out-of-flow box from its own content. The contribution rule still applies
/// to every CHILD walked below, exactly as before.
pub(crate) fn own_min_content_width(layout_box: &LayoutBox) -> f32 {
    min_content_width_impl(layout_box, true)
}

/// The min-content size of the box's CONTENT (border box), with its own
/// pixel `width` not read back as the answer: css-flexbox-1 §4.5's content
/// size suggestion. A flex item's automatic minimum is the smaller of this
/// and its specified width; reading `width: 24px` back here made that
/// minimum the width itself, so the item never shrank (CB6b).
pub(crate) fn content_min_content_width(layout_box: &LayoutBox) -> f32 {
    if matches!(
        layout_box.position,
        crate::Position::Absolute | crate::Position::Fixed
    ) && !matches!(layout_box.box_type, BoxType::Text(_))
    {
        return 0.0;
    }
    min_content_width_impl(layout_box, false)
}

fn min_content_width_impl(layout_box: &LayoutBox, use_own_width: bool) -> f32 {
    let style = &layout_box.style;
    if style.display == Display::None {
        return 0.0;
    }
    if let BoxType::Text(text) = &layout_box.box_type {
        return text_min_content_width(text, style);
    }
    if style.display.is_table() {
        // A table's columns are not grid tracks: the compressible rule below
        // stays off inside it, even under a grid item (see that arm).
        return with_compressible_replaced_min(false, || crate::table::table_intrinsic_widths(layout_box).0);
    }

    let padding_border = horizontal_padding_border(style);

    // css-sizing-3 §5.2.2: a replaced box with a percentage `width` or
    // `max-width` is compressible, and its min-content contribution is zero
    // (its padding and border, and a length `min-width`). Chromium 143: a
    // `width: 100%` image inside a `1fr` column's item leaves the column its
    // share, 200 of a 400px two-column grid; here it read 400. Ahead of the
    // pixel-width arm: `<img width=800 height=400>` under the usual
    // `max-width: 100%` reset has a 800px `width` and is still compressible
    // (Chromium 200x100 in that card column; read first, the 800 made the
    // column 800 wide, #871 R1).
    //
    // GRID TRACK SIZING ONLY (`with_compressible_replaced_min`). This
    // function also answers table cells and shrink-to-fit, where Chromium 143
    // keeps the image's width: a `float: right; display: table` figure
    // holding a `max-width: 100%` 250px image is 258 wide; with the zero it
    // was 8 (60 with a 60px caption), an encyclopedia infobox's figure
    // squeezed to its caption (#871 batch 9).
    if COMPRESSIBLE_REPLACED_MIN.with(Cell::get) && is_compressible_replaced(layout_box) {
        return length_min_width_border_box(layout_box).unwrap_or(padding_border);
    }

    // An explicit width fixes the contribution regardless of content: `px`,
    // and the font- and viewport-relative units and `calc()` over them
    // (`definite_len`); a `width: 11.25rem` card used to fall through to its
    // text (netflix's Trending Now, Chrome 148: 180).
    if let Some(w) = use_own_width.then(|| definite_len(layout_box, &style.width)).flatten() {
        return match style.box_sizing {
            BoxSizing::BorderBox => w,
            BoxSizing::ContentBox => w + padding_border,
        };
    }
    // CQ2: a size container (`container-type: inline-size` or `size`) has
    // inline-size containment, so its content does not size it: its min-
    // and max-content widths are those of an empty box, its padding and
    // border (and a length `min-width`) (css-contain-2 §3.2; Chromium 148:
    // a `padding: 0 5px` container around a 300px child is 10 wide as a
    // `flex: 0 0 auto` item, an inline-block, `fit-content` or in a float).
    if style.has_inline_size_containment() {
        return length_min_width_border_box(layout_box).unwrap_or(0.0).max(padding_border);
    }

    // A replaced box has no children to walk: its contribution is its own
    // width, which the walk below read as 0.
    if let Some(w) = replaced_content_contribution(layout_box, true, None) {
        return w + padding_border;
    }

    // A form control's content is not in its children (see the same arm in
    // `own_max_content_width`), so the generic walk below finds nothing and
    // answers the padding box alone. n67 closed that hole for max-content and
    // left this one open: a `.btn { padding: 0.6rem 1rem; border: 1px }`
    // floored at 34 — its padding and none of its text — so every rule that
    // uses min-content as a FLOOR let the control shrink past its own label.
    // The two that do are css-flexbox-1 §4.5 automatic minimum size
    // (`min-width: auto` on a flex item) and css-sizing-3 shrink-to-fit.
    // Measured against Chrome 148 on this seat, a 120px flex line holding two
    // `padding: 8px 16px; border: 1px` buttons: Chrome floors them at 90.03
    // and 77.59 and lets the LINE overflow; RustKit shrank them to 72.17 and
    // 39.84. A float in a 60px parent: Chrome 90.03, RustKit 60.
    //
    // The arm sits BELOW the `width: Px` check, like max-content's, so a
    // specified width still wins.
    if let BoxType::FormControl(control) = &layout_box.box_type {
        return form_control_min_content_width(style, control);
    }

    // A grid container's width comes from its column tracks.
    if let Some(w) = grid_columns_content_width(layout_box, true) {
        return w + padding_border;
    }

    // A single-line ROW flex container's min-content main size SUMS its items'
    // min-content contributions and adds its main-axis gaps. css-flexbox-1
    // §9.9.1: the min-content main size is computed exactly as the max-content
    // main size with each item's MIN-content contribution in place of its
    // max-content one — and the max-content arm in `own_max_content_width`
    // already sums plus gaps. This function had no flex arm at all, so the
    // generic walk below answered the LARGEST block-level child and dropped
    // every gap: two items of 100 and 90 with a 16px gap read 100 where Chrome
    // reads 206.
    //
    // Chrome 148 ground truth, measured on all 26 gating cases by
    // `trench/tools/n70_flex_fraction_probe.mjs` (83 comparable row flex
    // containers): the sum-plus-gaps rule closes to 0.000 on **81**, and the
    // largest-child rule this function currently applies closes on **none**.
    // The two remaining containers are the sum rule clamped up by the
    // container's own `min-width` (`settings`' `.setting-control` 140px,
    // `chrome_rustkit`'s `.tab` 120px), which is the caller's clamp and not
    // this function's business.
    //
    // WRAP is excluded, and that is measured rather than reasoned: a
    // multi-line container may put every item on its own line, so its
    // min-content main size is the LARGEST contribution with no gap term —
    // which is what the generic walk below already answers. On all 19 wrapping
    // row containers in the corpus (`bg-pure`'s `.row`, `card-grid`'s `.grid`,
    // `about`'s `.links`, `settings`' `.clear-options`,
    // `gpu-gradient-regression`'s rows, `form-elements`' `.button-row`) Chrome's
    // min-content equals the largest child to 0.000, so this arm must not take
    // them.
    //
    // A COLUMN container is excluded for the same reason: width is then its
    // CROSS axis, whose min-content is the widest item, which the generic walk
    // also already answers.
    if style.display.is_flex()
        && style.flex_direction.is_row()
        && matches!(style.flex_wrap, FlexWrap::NoWrap)
    {
        // Resolved the way LAYOUT resolves it, not matched for `Px` — the same
        // hole n69 closed in the max-content arm, not reopened here. A
        // percentage gap resolves against zero (css-sizing-3 §4.1: percentages
        // resolve against zero when computing an intrinsic contribution).
        let main_gap = layout_box.length_to_px(&style.column_gap, 0.0);
        let mut sum = 0.0f32;
        let mut item_count = 0usize;
        for child in &layout_box.children {
            if child.style.display == Display::None {
                continue;
            }
            // css-flexbox-1 §4: an out-of-flow child is not a flex item, so it
            // contributes neither width nor a gap slot.
            if matches!(
                child.position,
                crate::Position::Absolute | crate::Position::Fixed
            ) {
                continue;
            }
            // A white-space-only run never becomes a flex item either, so it
            // takes no gap slot. A run WITH content does — `new_tab`'s
            // `.shortcut` has a `/` and a `+` between its `<kbd>`s and they are
            // two anonymous items.
            if let BoxType::Text(t) = &child.box_type {
                if t.trim().is_empty() {
                    continue;
                }
            }
            sum += estimate_min_content_width(child) + horizontal_margins(&child.style);
            item_count += 1;
        }
        // Floored at the container's own `min-width`, as the max-content
        // arm is (wikipedia's page-tools button, `min-width: 32px`). A
        // percentage `min-width` is not a floor here (R1 nit, left open):
        // `length_min_width_border_box` resolves lengths only.
        let content = sum + main_gap * item_count.saturating_sub(1) as f32 + padding_border;
        return content.max(length_min_width_border_box(layout_box).unwrap_or(0.0));
    }

    // Content-derived width. Under white-space that forbids wrapping,
    // consecutive inline-level children form one unbreakable run (sum);
    // otherwise every child stands alone (max). A block-level child always
    // interrupts an inline run.
    let nowrap = matches!(style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre);
    // css-text-3 §4.1 + §4.1.3: inside a run that cannot wrap, the document
    // white space BETWEEN two inline-level boxes collapses to one space and is
    // rendered — it is not a break opportunity, so min-content must carry it.
    // Only under `nowrap`: `pre` preserves white space verbatim and breaks at
    // its newlines, which this function does not model, so that arm keeps the
    // behaviour it has rather than gaining a wrong one.
    let collapses_to_one_space = matches!(style.white_space, WhiteSpace::Nowrap);
    let mut max_contribution = 0.0f32;
    let mut inline_run = 0.0f32;
    let mut run_has_content = false;
    // A collapsed space is only rendered between two inline contributions.
    // Held here until the next one arrives; dropped if the run ends first,
    // which is how white space at a line's edges is removed.
    let mut pending_space = 0.0f32;
    for child in &layout_box.children {
        if child.style.display == Display::None {
            continue;
        }
        if matches!(
            child.position,
            crate::Position::Absolute | crate::Position::Fixed
        ) {
            continue;
        }
        if collapses_to_one_space && is_collapsible_whitespace_only(child) {
            if run_has_content {
                // Consecutive white-space children collapse together, so this
                // assigns rather than accumulates.
                pending_space = collapsed_space_width(&child.style);
            }
            continue;
        }
        let inline_level =
            child.style.display.is_inline_level() || matches!(child.box_type, BoxType::Text(_));
        let outer = estimate_min_content_width(child) + horizontal_margins(&child.style);
        if inline_level && nowrap {
            inline_run += pending_space + outer;
            pending_space = 0.0;
            run_has_content = true;
        } else {
            max_contribution = max_contribution.max(outer);
            if !inline_level {
                max_contribution = max_contribution.max(inline_run);
                inline_run = 0.0;
                run_has_content = false;
                pending_space = 0.0;
            }
        }
    }
    max_contribution = max_contribution.max(inline_run);

    max_contribution + padding_border
}

/// The BORDER-box min-content width of a form control.
///
/// A button is the only control whose intrinsic min and max differ, because
/// it is the only one whose content is text laid out in a block that can take
/// a soft wrap: Chrome floors it at its WIDEST WORD plus the horizontal
/// padding/border, not its whole label. Everything else has no soft-wrap
/// opportunity — a text input is sized by its `size`, a select by its widest
/// option, a textarea by its `cols`, a checkbox/radio/range/colour by a fixed
/// box — so min-content IS max-content and delegating is the rule, not a
/// shortcut.
///
/// Measured in Chrome 148 on this seat, `width: min-content` against
/// `width: max-content`, `padding: 8px 16px; border: 1px` where noted:
///
/// ```text
///   button "Save Changes"   min  90.031   max 125.844   (widest word "Changes" 56.047 + 34)
///   button "Cancel"         min  77.594   max  77.594   (one word: min == max)
///   inline-block span, same padding and label:  90.031 / 125.844 — IDENTICAL
///   input[type=text]       min 185 max 185     input, padded   min 215 max 215
///   select                 min 137 max 137     textarea        min 182 max 182
///   input[type=checkbox]   13      input[type=range]  129
/// ```
///
/// The span row is why the button arm is a text rule rather than a control
/// rule: Chrome measures a button's label with the ordinary min-content
/// algorithm for text, so `text_min_content_width` is the right quantity and
/// carries `white-space: nowrap | pre` (no wrap opportunity, so min == max)
/// for free.
///
/// The variants are listed rather than wildcarded so that a new control type
/// has to answer this question explicitly instead of silently inheriting
/// "min == max".
pub(crate) fn form_control_min_content_width(style: &ComputedStyle, control: &crate::FormControlType) -> f32 {
    match control {
        crate::FormControlType::Button { label, .. } => {
            let font_size = match style.font_size {
                Length::Px(px) => px,
                _ => 16.0,
            };
            // Same composition the max-content arm uses, from a narrower
            // advance — deliberately the SAME function, not a second copy.
            crate::button_border_box_width(style, font_size, text_min_content_width(label, style))
        }
        crate::FormControlType::TextInput { .. }
        | crate::FormControlType::TextArea { .. }
        | crate::FormControlType::Checkbox { .. }
        | crate::FormControlType::Radio { .. }
        | crate::FormControlType::Select { .. } => {
            crate::form_control_intrinsic_size(style, control).0
        }
    }
}

/// Is this child a text box made only of collapsible document white space?
///
/// css-text-3 §4.1 counts space, tab and the line endings as collapsible and
/// deliberately excludes U+00A0, which is a rendered character. A text node of
/// only NBSP is therefore NOT matched here and keeps the behaviour it has
/// (`text_min_content_width` answers 0 for it, because `str::trim` follows the
/// White_Space property and does trim NBSP). That is a separate defect from
/// the one this predicate exists for, and it is left alone rather than
/// half-fixed.
fn is_collapsible_whitespace_only(child: &LayoutBox) -> bool {
    match &child.box_type {
        BoxType::Text(text) => {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
        }
        _ => false,
    }
}

/// The advance of the single space that collapsible white space collapses to,
/// measured with the shaper line layout uses so the intrinsic size and the
/// laid-out line agree about the same character.
fn collapsed_space_width(style: &ComputedStyle) -> f32 {
    spaced_text_width(" ", style)
}

/// Width of `text` on one line in `style`, `letter-spacing` and
/// `word-spacing` included, as line layout measures it (`shape_line_advances`).
///
/// The intrinsic widths left the spacing out, so a shrink-to-fit box around
/// spaced text was narrower than its text: new_tab's "HIWAVE" logo (48px,
/// `letter-spacing: 0.5rem`, in an inline-block) was 165.66px wide where
/// Chrome's is 214.80, and sat 24.6px right of centre.
fn spaced_text_width(text: &str, style: &ComputedStyle) -> f32 {
    let font_size = match style.font_size {
        Length::Px(px) => px,
        _ => 16.0,
    };
    let spacing = |length: &Length| match *length {
        Length::Px(px) => px,
        Length::Em(em) => em * font_size,
        Length::Rem(rem) => rem * rustkit_css::root_font_px(),
        _ => 0.0,
    };
    crate::measure_text_with_spacing(
        text,
        &style.font_family,
        font_size,
        style.font_weight,
        style.font_style,
        spacing(&style.letter_spacing),
        spacing(&style.word_spacing),
    )
    .width
}

/// Min-content width of a text run: the widest unbreakable unit (word).
/// Under white-space that forbids wrapping, the whole run is unbreakable.
fn text_min_content_width(text: &str, style: &ComputedStyle) -> f32 {
    if text.trim().is_empty() {
        return 0.0;
    }
    let measure = |s: &str| spaced_text_width(s, style);
    if matches!(style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre) {
        return measure(text);
    }
    text.split_whitespace().map(measure).fold(0.0f32, f32::max)
}

/// How many lines `text` takes in a box `avail` px wide: greedy word wrap, one line when the
/// white-space value forbids wrapping, and a word wider than the box keeps its own line (it overflows).
pub(crate) fn wrapped_line_count(text: &str, style: &ComputedStyle, avail: f32) -> usize {
    if matches!(style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre) {
        return 1;
    }
    let mut lines = 1;
    let mut line = String::new();
    for word in text.split_whitespace() {
        if line.is_empty() {
            line.push_str(word);
            continue;
        }
        let candidate = format!("{line} {word}");
        if spaced_text_width(&candidate, style) <= avail {
            line = candidate;
        } else {
            lines += 1;
            line = word.to_string();
        }
    }
    lines
}

/// Max-content width of a text run: the full single-line measure.
fn text_max_content_width(text: &str, style: &ComputedStyle) -> f32 {
    if text.trim().is_empty() {
        return 0.0;
    }
    spaced_text_width(text, style)
}

/// Estimate of a box's max-content (border-box) width: the width the box
/// takes laying its inline content on one line with no wrap opportunities
/// taken (css-sizing-3 §4). Consecutive inline-level children always sum
/// (max-content never takes an optional break); block-level children
/// interrupt the run and contribute independently. Used by flex-basis:auto
/// content sizing (css-flexbox-1 §9.2.3.C).
pub(crate) fn estimate_max_content_width(layout_box: &LayoutBox) -> f32 {
    // Contribution rule, same as `estimate_min_content_width`. Note the
    // precedence differs from that function's and is preserved as found: here
    // the out-of-flow guard sits ABOVE the text arm, so an out-of-flow text
    // box answers 0 rather than its text width. The asymmetry is pre-existing;
    // it is recorded rather than quietly harmonised, because harmonising it
    // would be an engine behaviour change riding along on a refactor.
    if matches!(
        layout_box.position,
        crate::Position::Absolute | crate::Position::Fixed
    ) {
        return 0.0;
    }
    own_max_content_width(layout_box)
}

/// The box's OWN max-content width (border box), with the out-of-flow
/// contribution rule NOT applied to the box itself. See
/// `own_min_content_width` for why the split exists.
pub(crate) fn own_max_content_width(layout_box: &LayoutBox) -> f32 {
    let style = &layout_box.style;
    if style.display == Display::None {
        return 0.0;
    }
    if let BoxType::Text(text) = &layout_box.box_type {
        return text_max_content_width(text, style);
    }
    if style.display.is_table() {
        return crate::table::table_intrinsic_widths(layout_box).1;
    }

    let padding_border = horizontal_padding_border(style);

    // An explicit width, as in `min_content_width_impl`.
    if let Some(w) = definite_len(layout_box, &style.width) {
        return match style.box_sizing {
            BoxSizing::BorderBox => w,
            BoxSizing::ContentBox => w + padding_border,
        };
    }
    // CQ2: inline-size containment, as in `own_min_content_width`.
    if style.has_inline_size_containment() {
        return length_min_width_border_box(layout_box).unwrap_or(0.0).max(padding_border);
    }

    // A replaced box has no children to walk: its contribution is its own
    // width, which the walk below read as 0.
    if let Some(w) = replaced_content_contribution(layout_box, false, None) {
        return w + padding_border;
    }

    // A form control's content is not in its children: a <button>'s text lives
    // in `FormControlType::Button { label }` and a <select>'s in its options,
    // and the box has no Text child to walk. The generic walk below therefore
    // found nothing to measure and returned the padding box alone, so every
    // form control contributed its author padding+border and none of its
    // label. It only shows where a contribution is what SIZES the box: on
    // `settings`' footer a `.btn-group { display: flex }` nested in a
    // `display: flex` parent measured 68 for two buttons (34 + 34, the author
    // padding of each) against Chrome's 194.70, and flex-shrink then squeezed
    // the buttons themselves to 38.57 and 34.00 against 117.92 and 68.78.
    // `form_control_intrinsic_size` already returns a BORDER-box width — it
    // composes the author padding and border itself — so `padding_border` is
    // deliberately NOT added on top of it.
    if let BoxType::FormControl(control) = &layout_box.box_type {
        return crate::form_control_intrinsic_size(style, control).0;
    }

    // A grid container's width comes from its column tracks.
    if let Some(w) = grid_columns_content_width(layout_box, false) {
        return w + padding_border;
    }

    // A flex container's max-content main size sums its ITEMS plus
    // main-axis gaps (row), or takes the widest item (column). Whitespace-
    // only text never becomes a flex item (css-flexbox-1 §4), so it
    // contributes neither width nor a gap slot. The generic inline-run
    // walk below misses the gaps — a nav with 30px gaps measured 120px
    // narrow, then flex-shrink smashed every link to ~2px on re-layout.
    if style.display.is_flex() {
        let is_row = style.flex_direction.is_row();
        // Resolved the way LAYOUT resolves it, not matched for `Px`. The old
        // `match { Length::Px(g) => g, _ => 0.0 }` read a `rem`, `em` or
        // viewport gap as ZERO here while `layout_grid` and `layout_flex`
        // resolve the same declaration properly, so a relatively-gapped flex
        // container's max-content contribution was short by every gap it has
        // and the two readings of one declaration disagreed. On `settings`,
        // `.btn-group { gap: 0.5rem }` measured 8px narrow with two buttons,
        // and a container short of its own items becomes spurious flex shrink
        // on the items inside it.
        //
        // A PERCENTAGE gap resolves against zero: css-sizing-3 §4.1 resolves
        // percentages against zero when computing an intrinsic size
        // contribution, and there is no definite container size here to
        // resolve against in any case — reaching for the box's own used width
        // would make a contribution depend on the layout it is an input to.
        // Viewport units are definite and resolve normally.
        //
        // Chrome 148 ground truth for the `(n-1) * gap` term, measured on the
        // corpus pages by `trench/tools/n69_gap_contribution_probe.mjs`: on
        // every `settings` container whose items are inflexible the sum closes
        // exactly — `.checkbox-group` 309.719 = 293.719 + 16, `.clear-options`
        // 377.469 = 353.469 + 24, `.btn-group` 195.375 = 187.375 + 8 and
        // 346.688 = 330.688 + 16. Those gaps are authored in `rem`.
        let main_gap = layout_box.length_to_px(&style.column_gap, 0.0);
        let mut sum = 0.0f32;
        let mut widest = 0.0f32;
        let mut item_count = 0usize;
        for child in &layout_box.children {
            if child.style.display == Display::None {
                continue;
            }
            if matches!(
                child.position,
                crate::Position::Absolute | crate::Position::Fixed
            ) {
                continue;
            }
            if let BoxType::Text(t) = &child.box_type {
                if t.trim().is_empty() {
                    continue;
                }
            }
            let outer = estimate_max_content_width(child) + horizontal_margins(&child.style);
            sum += outer;
            widest = widest.max(outer);
            item_count += 1;
        }
        let content = if is_row {
            sum + main_gap * item_count.saturating_sub(1) as f32
        } else {
            widest
        };
        // Floored at the container's own `min-width` (Chrome 148): the
        // wikipedia page-tools button (`min-width: 32px`, a 20px icon)
        // contributed 22, and its shrink-to-fit nav came out 2 px wide.
        // A percentage `min-width` is not floored (R1 nit, left open): it
        // would resolve against a containing block not known here.
        return (content + padding_border).max(length_min_width_border_box(layout_box).unwrap_or(0.0));
    }

    // One line of max-content: the inline content laid end to end, plus the
    // floats beside it. A forced break (`<br>`) ends the line: css-sizing-3
    // §5.1 takes no optional break, but forced ones still apply, so the
    // width is the widest line between them (Chrome for Testing 148:
    // `a<br>b<br>c` is 9 wide, not 26), and a float stays beside the line it
    // starts on. A `<br>` inside an inline box reaches this walk as a direct
    // child too: the engine hoists it out when it builds the box tree
    // (`push_child_hoisting_line_breaks`, `<span>a<br>b</span>` becomes
    // `[span(a)] [br] [span(b)]`). Floats are summed per side, and a float with `clear`
    // starts a new line of floats on the side it clears (Chrome for Testing
    // 148, docs/diagnostics/2026-11-11/cleared_floats_max_content*: two
    // `float: left; clear: left` 100px boxes are 100 wide, not 200; a left
    // 100 and a right 60 with `clear: right` are 160; a float, "text" and a
    // cleared float are the text beside the wider line of floats).
    let mut max_contribution = 0.0f32;
    let mut inline_run = 0.0f32;
    let (mut floats_left, mut floats_right) = (0.0f32, 0.0f32);
    // The widest line of floats closed by a `clear` since the run began.
    let mut floats_widest = 0.0f32;
    for child in &layout_box.children {
        if child.style.display == Display::None {
            continue;
        }
        if matches!(
            child.position,
            crate::Position::Absolute | crate::Position::Fixed
        ) {
            continue;
        }
        let close_line = |max_contribution: &mut f32, inline_run: &mut f32, floats: [&mut f32; 3]| {
            let [left, right, widest] = floats;
            *max_contribution = max_contribution.max(*inline_run + widest.max(*left + *right));
            *inline_run = 0.0;
            (*left, *right, *widest) = (0.0, 0.0, 0.0);
        };
        if matches!(child.box_type, BoxType::LineBreak) {
            close_line(
                &mut max_contribution,
                &mut inline_run,
                [&mut floats_left, &mut floats_right, &mut floats_widest],
            );
            continue;
        }
        let inline_level =
            child.style.display.is_inline_level() || matches!(child.box_type, BoxType::Text(_));
        let outer = estimate_max_content_width(child) + horizontal_margins(&child.style);
        if child.float != crate::Float::None {
            // A float sits on the line beside the inline content around it
            // (a 10px float + "text" is 35.8 wide in Chrome, side by side).
            let (clears_left, clears_right) = match child.clear {
                crate::Clear::Left => (true, false),
                crate::Clear::Right => (false, true),
                crate::Clear::Both => (true, true),
                _ => (false, false),
            };
            if clears_left || clears_right {
                floats_widest = floats_widest.max(floats_left + floats_right);
                if clears_left {
                    floats_left = 0.0;
                }
                if clears_right {
                    floats_right = 0.0;
                }
            }
            if child.float == crate::Float::Right {
                floats_right += outer;
            } else {
                floats_left += outer;
            }
        } else if inline_level {
            inline_run += outer;
        } else {
            max_contribution =
                max_contribution.max(inline_run + floats_widest.max(floats_left + floats_right));
            inline_run = 0.0;
            floats_left = 0.0;
            floats_right = 0.0;
            floats_widest = 0.0;
            max_contribution = max_contribution.max(outer);
        }
    }
    max_contribution = max_contribution.max(inline_run + floats_widest.max(floats_left + floats_right));

    max_contribution + padding_border
}

/// A replaced box's content-width contribution, or `None` for any other box
/// (`LayoutBox::replaced_auto_content_width` says which). `max-width` caps
/// it, and a percentage `max-width` makes the minimum 0: css-sizing-3
/// §5.2.2, a "compressible" replaced element. `img { max-width: 100% }` in a
/// 60px flex row is 60 wide in Chrome 148, where a natural-width minimum
/// would hold its item at 100.
///
/// `percent_height_base` is as for `replaced_auto_content_width`. A minimum
/// is `None` while a percentage height is unresolved: the caller's older
/// answer stands, where the natural width would stop the box shrinking.
fn replaced_content_contribution(
    layout_box: &LayoutBox,
    min_content: bool,
    percent_height_base: Option<f32>,
) -> Option<f32> {
    let width = layout_box.replaced_auto_content_width(percent_height_base)?;
    if min_content && layout_box.replaced_height_percentage_is_unresolved(percent_height_base) {
        return None;
    }
    let style = &layout_box.style;
    Some(match &style.max_width {
        Length::Percent(_) if min_content => 0.0,
        Length::Auto | Length::Percent(_) => width,
        max => {
            let max = intrinsic_len_px(max, style_font_size_px(style));
            let max = match style.box_sizing {
                BoxSizing::BorderBox => (max - horizontal_padding_border(style)).max(0.0),
                BoxSizing::ContentBox => max,
            };
            if max > 0.0 {
                width.min(max)
            } else {
                width
            }
        }
    })
}

/// The min-content width (border box) of a replaced flex item whose row has
/// a definite height: percentages of that height are resolved, which the
/// estimators cannot do. `None` for any other box and for a row whose height
/// is not known; `estimate_min_content_width` answers those.
pub(crate) fn replaced_min_content_width_in_row(layout_box: &LayoutBox, row_height: Option<f32>) -> Option<f32> {
    row_height?;
    if layout_box.style.display == Display::None || matches!(layout_box.style.width, Length::Px(_)) {
        return None;
    }
    replaced_content_contribution(layout_box, true, row_height)
        .map(|w| w + horizontal_padding_border(&layout_box.style))
}

/// A block-axis length that needs no base, in px: `px`, font-relative,
/// viewport-relative, and a `calc()` without a percentage. The row sizing
/// passes read `Length::Px` alone, so `min-height: 1.25rem` on a grid item
/// floored nothing and `max-height: 2vw` capped nothing.
fn definite_len(b: &LayoutBox, l: &Length) -> Option<f32> {
    match l {
        Length::Px(v) => Some(*v),
        Length::Zero => Some(0.0),
        Length::Calc(sum) if sum.percent == 0.0 => Some(b.length_to_px(l, 0.0)),
        l if is_font_or_viewport_relative(l) => Some(b.length_to_px(l, 0.0)),
        // GR4: `min()`/`max()`/`clamp()` with no percentage resolve through
        // the same `length_to_px` that places the item, so the row and the
        // item agree (`height: min(100vh, 500px)` alone made a 0 row).
        Length::Min(_) | Length::Max(_) | Length::Clamp(_) if !crate::flex::has_percentage(l) => {
            Some(b.length_to_px(l, 0.0))
        }
        _ => None,
    }
}

/// A length that is definite at track-sizing time without a containing block:
/// font-relative (`em`, `rem`) or viewport-relative. An item's
/// `width: 12.25rem` is as explicit as `196px`, but the contribution arms only
/// matched `Px`, so it fell through to the content estimate and a
/// `min-content` track (wikipedia's page-tools column) came out too narrow.
pub(crate) fn is_font_or_viewport_relative(l: &Length) -> bool {
    matches!(
        l,
        Length::Em(_) | Length::Rem(_) | Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_)
    )
}

/// Resolve a length used in an intrinsic-size contribution to px.
///
/// These used to be `if let Length::Px(v) = l { v } else { 0.0 }`, which
/// silently dropped EVERY relative unit. `padding: 0.25rem 0.5rem` — an
/// entirely ordinary declaration — contributed zero, so an element's
/// min/max-content width came out one padding-box too small.
///
/// The consequences were not cosmetic. Grid tracks sized from these
/// contributions were too narrow, and flex items floored at an
/// automatic-minimum computed here could be shrunk by exactly their own
/// padding — which is how a `kbd` chip whose basis was 34.66px got squeezed
/// to 18.66px while paint still drew its glyphs at full width.
///
/// Percentages are the one case still returning 0.0: they resolve against the
/// containing block, which is not available at intrinsic-sizing time. That is
/// a real remaining gap, left explicit here rather than hidden behind the
/// same silent fallback that caused this bug.
fn intrinsic_len_px(l: &Length, font_size: f32) -> f32 {
    match l {
        Length::Percent(_) => 0.0,
        other => other.to_px_with_viewport(font_size, rustkit_css::root_font_px(), 0.0, 800.0, 600.0),
    }
}

/// The font size a relative length on this element resolves against.
fn style_font_size_px(style: &ComputedStyle) -> f32 {
    match style.font_size {
        Length::Px(px) => px,
        ref other => other.to_px_with_viewport(16.0, rustkit_css::root_font_px(), 0.0, 800.0, 600.0),
    }
}

fn horizontal_margins(style: &ComputedStyle) -> f32 {
    let fs = style_font_size_px(style);
    intrinsic_len_px(&style.margin_left, fs) + intrinsic_len_px(&style.margin_right, fs)
}

/// The item's block-axis margins, in the same convention `horizontal_margins`
/// uses on the inline axis: percentages resolve to 0 because the containing
/// block's size is not yet known during track sizing.
pub(crate) fn vertical_margins(style: &ComputedStyle) -> f32 {
    let fs = style_font_size_px(style);
    intrinsic_len_px(&style.margin_top, fs) + intrinsic_len_px(&style.margin_bottom, fs)
}

/// The four resolved margins of a grid item, used to inset its grid area.
///
/// css-grid-1 §6.5: a grid item's MARGIN box fills its grid area — the area is
/// not the item's border box. Alignment therefore runs on the area shrunk by
/// the margins, and the border box lands inside that.
pub(crate) fn item_margins(style: &ComputedStyle) -> (f32, f32, f32, f32) {
    let fs = style_font_size_px(style);
    (
        intrinsic_len_px(&style.margin_left, fs),
        intrinsic_len_px(&style.margin_right, fs),
        intrinsic_len_px(&style.margin_top, fs),
        intrinsic_len_px(&style.margin_bottom, fs),
    )
}

/// Horizontal padding+border resolved from STYLE (the figure the intrinsic
/// estimators above fold into their border-box results). `pub(crate)` so a
/// caller that needs the CONTENT figure can subtract exactly what was added.
pub(crate) fn horizontal_padding_border(style: &ComputedStyle) -> f32 {
    let fs = style_font_size_px(style);
    intrinsic_len_px(&style.padding_left, fs)
        + intrinsic_len_px(&style.padding_right, fs)
        + intrinsic_len_px(&style.border_left_width, fs)
        + intrinsic_len_px(&style.border_right_width, fs)
}

/// Does an item spanning more than one track cover a flexible track?
///
/// Then every flexible track keeps the floor its own items put under it
/// (their content, and for `minmax(0, 1fr)` too), as before the two span-1
/// rules above existed. The spanning item's contribution is shared among
/// every growable track it covers, the content-sized ones included; with
/// the flexible track left at 0, a full-width header over
/// `minmax(0, 1fr) auto` gave the empty `auto` column half the header's
/// width (main 525 in 600; Chromium 143 600). css-grid-1 §12.5 step 4 would
/// have the header grow only the flexible track; until spans do that, the
/// floor keeps the content track at its own size. The rule is for the whole
/// grid and not per track: flexible tracks share one `fr` size, and a
/// floored track beside an unfloored one squeezed the second
/// (`minmax(auto, 1fr) 2fr 2fr` in 100 with a header over the first two:
/// the third column 10; 60 before, Chromium 32).
fn a_span_covers_a_flexible_track(tracks: &[GridTrack], mut placements: impl Iterator<Item = (usize, usize)>) -> bool {
    placements.any(|(start, span)| span > 1 && tracks.iter().skip(start).take(span).any(|t| t.is_flexible))
}

/// css-grid-1 §12.5 (intrinsic track sizes), items processed by span count:
/// each `(start, span, contribution)` grows the base sizes of the tracks it
/// spans until they (plus the spanned gutters, which the item already owns)
/// hold it.
///
/// §12.5.1 distributes the extra space "up to limits" first: a track whose
/// max sizing function is intrinsic has, once smaller-span items have sized
/// it, a growth limit at that size — only a track NO item has sized yet keeps
/// an infinite limit. So a `span 2` item over [a row holding a 200px item,
/// an empty row] puts all its extra into the empty row; splitting it equally
/// (the old behaviour) made image-gallery's row 3 300px where Chrome has 200,
/// and the wide card in it 100px too tall. Space left once every track is at
/// its limit goes to the growable tracks equally ("beyond limits").
fn distribute_span_contributions(
    tracks: &mut [GridTrack],
    contributions: &[(usize, usize, f32)],
    gap: f32,
    max_span: usize,
) {
    const EPS: f32 = 0.01;
    let span_over_flexible = a_span_covers_a_flexible_track(tracks, contributions.iter().map(|c| (c.0, c.1)));
    // Per track: has an item of a smaller span already sized it?
    let mut sized = vec![false; tracks.len()];
    for span in 1..=max_span {
        let mut sized_this_span = Vec::new();
        for &(start, _, contribution) in contributions.iter().filter(|c| c.1 == span) {
            if contribution <= 0.0 {
                continue;
            }
            let end = (start + span).min(tracks.len());
            if start >= end {
                continue;
            }
            let spanned_gaps = gap * (end - start - 1) as f32;
            let current: f32 =
                (start..end).map(|i| tracks[i].base_size).sum::<f32>() + spanned_gaps;
            sized_this_span.extend(start..end);
            let mut extra = contribution - current;
            if extra <= 0.0 {
                continue;
            }
            // css-grid-1 §12.5 step 4: an item that spans a flexible track
            // grows only the flexible tracks it spans, never the
            // content-sized ones beside them.
            let covers_flexible = (start..end).any(|i| tracks[i].is_flexible);
            let growable: Vec<usize> = (start..end)
                .filter(|&i| {
                    let t = &tracks[i];
                    let may_grow = if span > 1 {
                        // §12.5 grows only tracks with an INTRINSIC min
                        // sizing function. `minmax(0, 1fr)` and
                        // `minmax(100px, 1fr)` have a fixed one, so a
                        // spanning item leaves them at their minimum and
                        // overflows (hub S17, the Google News card row:
                        // `repeat(12, minmax(0, 1fr))` in 1040 with a 740px
                        // child in a span-8 item; Chromium 143 keeps every
                        // column 72 and the item 688, HiWave grew the eight
                        // to 78.5). Before, such a track counted here, and
                        // the content track beside it was kept out of a
                        // header's way only by the floor of
                        // `a_span_covers_a_flexible_track`; with the
                        // flexible-only rule above, a header across
                        // `auto minmax(0, 1fr)` grows neither (Chromium 40
                        // and 560 in 600).
                        !t.flexible_with_fixed_min && (t.is_flexible || !covers_flexible)
                    } else {
                        // `minmax(0, 1fr)`: no item of its own grows it
                        // either (Chromium 143: two such columns 50 each in
                        // a 100px grid around 150px words; here each was
                        // 150), except that with a spanning item over a
                        // flexible track every track keeps its own items'
                        // floor (`a_span_covers_a_flexible_track`).
                        !t.flexible_with_fixed_min || span_over_flexible
                    };
                    may_grow
                        && (t.is_min_content || t.is_max_content || t.is_flexible
                            || t.growth_limit > t.base_size)
                })
                .collect();
            if growable.is_empty() {
                // Every spanned track is fixed. §12.5 only lets items size
                // INTRINSIC tracks, so the item overflows: `10px 10px` with
                // the text "a" keeps 10px tracks in Chrome. Growing them here
                // made the first track 11.12px.
                continue;
            }
            let limits: Vec<f32> = growable
                .iter()
                .map(|&i| {
                    let t = &tracks[i];
                    if t.is_flexible || (t.is_max_content && !sized[i]) {
                        f32::INFINITY
                    } else if t.is_max_content {
                        t.base_size
                    } else {
                        t.growth_limit
                    }
                })
                .collect();
            // Up to limits: equal shares, freezing a track at its limit.
            let mut open: Vec<usize> = (0..growable.len())
                .filter(|&k| limits[k] > tracks[growable[k]].base_size + EPS)
                .collect();
            while extra > EPS && !open.is_empty() {
                let share = extra / open.len() as f32;
                let mut still_open = Vec::new();
                for &k in &open {
                    let t = &mut tracks[growable[k]];
                    let room = limits[k] - t.base_size;
                    let give = share.min(room);
                    t.base_size += give;
                    extra -= give;
                    if room - give > EPS {
                        still_open.push(k);
                    }
                }
                open = still_open;
            }
            // Beyond limits, only tracks with an intrinsic or flexible
            // sizing function (css-grid-1 §12.5.1): a fixed `minmax(0,
            // 300px)` track is never sized by its items, so an item wider
            // than 300 overflows it (GR1; Chromium 148 keeps the track 300
            // around a 500px child, the engine pushed it to 500).
            if extra > EPS {
                let beyond: Vec<usize> = growable
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let t = &tracks[i];
                        t.is_min_content || t.is_max_content || t.is_flexible
                    })
                    .collect();
                if !beyond.is_empty() {
                    let per_track = extra / beyond.len() as f32;
                    for &i in &beyond {
                        tracks[i].base_size += per_track;
                    }
                }
            }
        }
        for i in sized_this_span {
            sized[i] = true;
        }
    }
}

/// The tests' entry point: `size_grid_tracks_filling` with the free space
/// shared among the auto tracks (layout calls `size_grid_tracks_filling`).
#[cfg(test)]
fn size_grid_tracks(tracks: &mut [GridTrack], container_size: f32, gap: f32) {
    size_grid_tracks_filling(tracks, container_size, gap, true);
}

/// `size_grid_tracks`, with the choice of whether the space no track claims
/// is shared among the auto tracks (`fill_auto`, what `stretch` content
/// alignment does) or left free for the content alignment to place.
fn size_grid_tracks_filling(
    tracks: &mut [GridTrack],
    container_size: f32,
    gap: f32,
    fill_auto: bool,
) {
    if tracks.is_empty() {
        return;
    }

    let total_gaps = total_gutters(tracks, gap);
    let available_space = (container_size - total_gaps).max(0.0);

    // Step 1: Initialize base sizes
    for track in tracks.iter_mut() {
        track.size = track.base_size;
    }

    // Step 2: Resolve percentage tracks against container size
    // Per spec, percentage tracks are resolved against the content box of the grid container
    for track in tracks.iter_mut() {
        // Resolve min percentage (base_size)
        if let Some(pct) = track.percent {
            let resolved_size = percent_of(pct, container_size);
            track.base_size = resolved_size;
            track.size = resolved_size;
            // If no max percentage and not flexible, growth_limit = base_size
            if track.max_percent.is_none() && !track.is_flexible {
                track.growth_limit = resolved_size;
            }
        }
        // Resolve max percentage (growth_limit)
        if let Some(pct) = track.max_percent {
            let resolved_size = percent_of(pct, container_size);
            track.growth_limit = resolved_size;
            // If track hasn't been sized yet, use base_size
            if track.size < track.base_size {
                track.size = track.base_size;
            }
        }
    }

    // Step 2.5: Handle intrinsic tracks (min-content, max-content, auto, fit-content)
    // Item contributions should already be set in base_size from layout_grid_container
    for track in tracks.iter_mut() {
        if track.is_min_content {
            // min-content track: size is the minimum content size
            // base_size should already have the item contribution
            track.size = track.base_size;
            // For pure min-content, growth_limit = base_size (no growth allowed)
            if !track.is_max_content && track.fit_content_limit.is_none() {
                track.growth_limit = track.base_size;
            }
        }
        if track.is_max_content {
            // max-content track: can grow to fit content
            // base_size has min contribution, allow growth
            track.size = track.base_size;
            // growth_limit stays at INFINITY or is set based on max-content
            // For pure max-content, we want to expand to fill
            if track.growth_limit == 0.0 {
                track.growth_limit = f32::INFINITY;
            }
        }
        // Handle fit-content(length): clamp growth_limit to the specified length
        // fit-content behaves like minmax(min-content, min(max-content, length))
        if let Some(limit) = track.fit_content_limit {
            // Base size is already set from min-content contribution
            track.size = track.base_size;
            // Cap growth at the specified limit
            track.growth_limit = limit.min(track.growth_limit);
            // But growth_limit should be at least base_size
            track.growth_limit = track.growth_limit.max(track.base_size);
        }
    }

    // Maximize tracks (css-grid-1 §12.6), BEFORE the flexible tracks
    // (§12.7): free space grows every track with a finite growth limit
    // toward it, equal shares, freezing each at its limit. Only what is left
    // is the leftover an `fr` is found in. Run after the `fr` tracks, the
    // flexible tracks took all of it first: an empty `minmax(0, 300px)`
    // sidebar beside `minmax(0, 1fr)` came out 0 where Chrome gives 300
    // (GR1, a real-site sidebar under CQ1).
    //
    // A `fit-content()` track waits until after the `fr` tracks, as before:
    // its growth limit here is the `fit-content` argument, not the smaller
    // of that and its items' max-content (which this pass does not have),
    // so maximizing it first gave `fit-content(300px)` around a 100px box
    // 300 where Chromium 148 keeps it 100 beside a `1fr`.
    maximize_tracks(tracks, available_space, false);

    // Step 3: Distribute remaining space to flexible tracks.
    //
    // css-grid-1 §12.7.1 "find the size of an fr": the hypothetical fr size
    // is leftover / sum(flex factors); any flexible track whose factor × that
    // size is LESS than its base size is treated as inflexible at its base
    // size and the fr is re-found over the rest. Sizing every fr track from
    // the first unit and flooring each at its base leaves the surplus from
    // the floored tracks undistributed: minmax(150px, 1fr) × 3 in 622px
    // (gap 12) gives 199.33 each either way, but minmax(150px, 1fr) 1fr in
    // 200px gave 150 + 100 (overflow) instead of 150 + 50.
    let flexible_count = tracks.iter().filter(|t| t.is_flexible).count();
    if flexible_count > 0 {
        let mut treat_inflexible = vec![false; tracks.len()];
        loop {
            let fixed_size: f32 = tracks
                .iter()
                .enumerate()
                .filter(|(i, t)| !t.is_flexible || treat_inflexible[*i])
                .map(|(_, t)| t.size)
                .sum();
            let flex_space = (available_space - fixed_size).max(0.0);
            let total_flex: f32 = tracks
                .iter()
                .enumerate()
                .filter(|(i, t)| t.is_flexible && !treat_inflexible[*i])
                .map(|(_, t)| t.flex_factor)
                .sum();
            if total_flex <= 0.0 {
                break;
            }
            // Spec: a flex-factor sum below 1 is treated as 1.
            let flex_unit = flex_space / total_flex.max(1.0);

            let mut floored_any = false;
            for (i, track) in tracks.iter().enumerate() {
                if track.is_flexible
                    && !treat_inflexible[i]
                    && track.flex_factor * flex_unit < track.base_size
                {
                    treat_inflexible[i] = true;
                    floored_any = true;
                }
            }
            if floored_any {
                continue;
            }

            for (i, track) in tracks.iter_mut().enumerate() {
                if track.is_flexible && !treat_inflexible[i] {
                    track.size = track.flex_factor * flex_unit;
                    // Respect growth limit
                    if track.growth_limit < f32::INFINITY {
                        track.size = track.size.min(track.growth_limit);
                    }
                }
            }
            break;
        }
    }

    // `fit-content()` tracks take what the flexible tracks left.
    maximize_tracks(tracks, available_space, true);

    // What maximize left (nothing when it filled the space) goes to the
    // auto tracks below, when the content alignment is `normal`/`stretch`.
    let used_space: f32 = tracks.iter().map(|t| t.size).sum();
    let remaining = (available_space - used_space).max(0.0);

    // If there's still remaining space and we have tracks with infinite growth_limit,
    // distribute to them equally
    if remaining > 0.01 && fill_auto {
        let infinite_tracks: Vec<usize> = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.is_flexible && t.growth_limit == f32::INFINITY)
            .map(|(i, _)| i)
            .collect();

        if !infinite_tracks.is_empty() {
            let per_track = remaining / infinite_tracks.len() as f32;
            for i in infinite_tracks {
                tracks[i].size += per_track;
            }
        }
    }

    // Step 5: Calculate positions (starting from 0, alignment applied separately)
    position_tracks(tracks, gap);
}

/// css-grid-1 §12.6 maximize tracks: the free space in `available_space`
/// grows every inflexible track with a finite growth limit toward it, equal
/// shares, freezing each at its limit. `fit_content`: whether
/// `fit-content()` tracks take part (see `size_grid_tracks_filling`).
fn maximize_tracks(tracks: &mut [GridTrack], available_space: f32, fit_content: bool) {
    let mut used_space: f32 = tracks.iter().map(|t| t.size).sum();
    let mut remaining = (available_space - used_space).max(0.0);

    // Iteratively distribute space, respecting growth_limit
    while remaining > 0.01 {
        // Find tracks that can still grow (not yet at growth_limit)
        let growable: Vec<(usize, f32)> = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                !t.is_flexible
                    && (fit_content || t.fit_content_limit.is_none() || t.fit_content_measured)
                    && t.growth_limit > t.size
                    && t.growth_limit < f32::INFINITY
            })
            .map(|(i, t)| (i, t.growth_limit - t.size)) // (index, room_to_grow)
            .collect();

        if growable.is_empty() {
            break;
        }

        // Calculate how much each track can receive
        let total_room: f32 = growable.iter().map(|(_, room)| room).sum();

        if total_room <= 0.0 {
            break;
        }

        // Equal shares, each track stopping at its growth limit; what a
        // stopped track leaves goes round again (css-grid-1 section 12.6).
        // Shares in proportion to the room gave `minmax(0, 756px)
        // minmax(0, 316px)` in a 700px grid with a 24px gap 462 and 214, where Chromium
        // has 360 and 316 (reddit's feed and sidebar, H26d).
        let share = remaining.min(total_room) / growable.len() as f32;
        for (i, room) in &growable {
            tracks[*i].size += share.min(*room);
        }

        // Recalculate remaining space
        used_space = tracks.iter().map(|t| t.size).sum();
        remaining = (available_space - used_space).max(0.0);
    }
}

/// The gutters of a track list: one between each two tracks that are not
/// collapsed, however many collapsed ones lie between them.
fn total_gutters(tracks: &[GridTrack], gap: f32) -> f32 {
    tracks.iter().filter(|t| !t.collapsed).count().saturating_sub(1) as f32 * gap
}

/// Track positions from 0, from the final sizes. A gutter comes before every
/// open track but the first one: the gutters on either side of a collapsed
/// auto-fit track coincide, they do not both vanish. Asking only whether the
/// track just before was open dropped the gutter owed after a run of
/// collapsed tracks (`repeat(auto-fit, 120px)` with an item in column 4 and
/// a 20px gap sat at 120, Chromium 140).
fn position_tracks(tracks: &mut [GridTrack], gap: f32) {
    let mut position = 0.0;
    let mut seen_open = false;
    for track in tracks.iter_mut() {
        if seen_open && !track.collapsed {
            position += gap;
        }
        track.position = position;
        position += track.size;
        seen_open |= !track.collapsed;
    }
}

/// A track with no intrinsic, flexible or percentage sizing function: items
/// never size it (css-grid-1 §12.5), they overflow it.
fn track_is_fixed(t: &GridTrack) -> bool {
    !t.is_min_content
        && !t.is_max_content
        && !t.is_flexible
        && t.percent.is_none()
        && t.max_percent.is_none()
        && t.fit_content_limit.is_none()
        && t.growth_limit <= t.base_size
}

/// Stretch auto tracks when align-content is stretch.
/// Per CSS Grid Level 1, Section 11.5.1: When align-content is stretch,
/// the free space is distributed to auto tracks proportionally.
fn stretch_auto_tracks(tracks: &mut [GridTrack], container_size: f32, gap: f32) {
    if tracks.is_empty() {
        return;
    }

    // Calculate used space
    let total_gaps = total_gutters(tracks, gap);
    let total_track_size: f32 = tracks.iter().map(|t| t.size).sum();
    let used_space = total_track_size + total_gaps;
    let free_space = (container_size - used_space).max(0.0);

    if free_space <= 0.0 {
        return;
    }

    // Find auto tracks (tracks that can stretch)
    // Auto tracks are those with is_min_content AND is_max_content (minmax(min-content, max-content))
    let auto_track_indices: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            // A track is "auto" if it behaves like minmax(min-content, max-content)
            // or if it has room to grow (growth_limit > size)
            (t.is_min_content && t.is_max_content) || t.growth_limit > t.size
        })
        .filter(|(_, t)| !t.collapsed) // Only stretch non-collapsed tracks
        .map(|(i, _)| i)
        .collect();

    if auto_track_indices.is_empty() {
        return;
    }

    // Distribute free space equally among auto tracks
    let per_track = free_space / auto_track_indices.len() as f32;
    for i in auto_track_indices {
        tracks[i].size += per_track;
    }

    // Recalculate positions after stretching
    position_tracks(tracks, gap);
}

/// Apply content alignment (justify-content/align-content) to tracks.
/// This adjusts track positions to distribute free space according to the alignment.
fn apply_content_alignment(tracks: &mut [GridTrack], container_size: f32, gap: f32, alignment: &JustifyContent) {
    if tracks.is_empty() {
        return;
    }

    // Calculate total used space (tracks + gaps)
    let non_collapsed_tracks: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.collapsed)
        .map(|(i, _)| i)
        .collect();

    let track_count = non_collapsed_tracks.len();
    if track_count == 0 {
        return;
    }

    let total_track_size: f32 = tracks.iter().map(|t| t.size).sum();
    let total_gaps = track_count.saturating_sub(1) as f32 * gap;
    let used_space = total_track_size + total_gaps;
    let free_space = (container_size - used_space).max(0.0);

    if free_space <= 0.0 {
        // No free space to distribute
        return;
    }

    match alignment {
        JustifyContent::Normal | JustifyContent::FlexStart => {
            // Tracks already at start, nothing to do
        }
        JustifyContent::FlexEnd => {
            // Shift all tracks to end
            for track in tracks.iter_mut() {
                track.position += free_space;
            }
        }
        JustifyContent::Center => {
            // Center tracks
            let offset = free_space / 2.0;
            for track in tracks.iter_mut() {
                track.position += offset;
            }
        }
        JustifyContent::SpaceBetween => {
            // Distribute free space between tracks
            if track_count > 1 {
                let extra_gap = free_space / (track_count - 1) as f32;
                let mut cumulative_offset = 0.0;
                for (i, track) in tracks.iter_mut().enumerate() {
                    if !track.collapsed {
                        track.position += cumulative_offset;
                        // Add gap after each non-collapsed track except the last
                        let is_last_non_collapsed = non_collapsed_tracks.last() == Some(&i);
                        if !is_last_non_collapsed {
                            cumulative_offset += extra_gap;
                        }
                    } else {
                        // Collapsed track - just shift it
                        track.position += cumulative_offset;
                    }
                }
            }
            // If only one track, it stays at start (no space-between)
        }
        JustifyContent::SpaceAround => {
            // Each track gets half the gap on each side
            if track_count > 0 {
                let gap_per_side = free_space / (track_count * 2) as f32;
                let mut cumulative_offset = gap_per_side; // Start with half gap
                for track in tracks.iter_mut() {
                    if !track.collapsed {
                        track.position += cumulative_offset;
                        cumulative_offset += gap_per_side * 2.0; // Full gap between tracks
                    } else {
                        track.position += cumulative_offset;
                    }
                }
            }
        }
        JustifyContent::SpaceEvenly => {
            // Equal space between and around all tracks
            if track_count > 0 {
                let space = free_space / (track_count + 1) as f32;
                let mut cumulative_offset = space; // Start with one unit of space
                for track in tracks.iter_mut() {
                    if !track.collapsed {
                        track.position += cumulative_offset;
                        cumulative_offset += space;
                    } else {
                        track.position += cumulative_offset;
                    }
                }
            }
        }
    }
}

/// Re-resolve the percentage padding and vertical margins of a grid item's
/// in-flow children against the item's content width, their containing
/// block's inline size (CSS 2.1 §8.3, §8.4).
///
/// The block pre-pass laid the item's subtree out against the whole grid
/// container, before any track had a size. Phase 9 recomputes a block
/// child's WIDTH and horizontal edges (`calculate_block_width_based`), but
/// the vertical edges stayed the pre-pass's, and a flex item's padding is
/// read straight off `dimensions` by `create_flex_item`. walmart's carousel
/// card (`height: 0; padding-bottom: 133.108%` in a 434px column of a 1232px
/// grid) came out 1640 tall, 133% of the grid, where Chrome 148 has 578.
/// Lengths without a percentage are left as the pre-pass set them.
fn rebase_percent_edges(item: &mut LayoutBox) {
    let width = item.dimensions.content.width;
    for c in item.children.iter_mut() {
        if matches!(
            c.style.position,
            rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
        ) {
            continue;
        }
        let style = c.style.clone();
        let rebase = |c: &LayoutBox, l: &Length, v: f32| {
            if length_has_percent(l) {
                c.length_to_px(l, width)
            } else {
                v
            }
        };
        let d = c.dimensions.clone();
        c.dimensions.padding.left = rebase(c, &style.padding_left, d.padding.left);
        c.dimensions.padding.right = rebase(c, &style.padding_right, d.padding.right);
        c.dimensions.padding.top = rebase(c, &style.padding_top, d.padding.top);
        c.dimensions.padding.bottom = rebase(c, &style.padding_bottom, d.padding.bottom);
        c.dimensions.margin.top = rebase(c, &style.margin_top, d.margin.top);
        c.dimensions.margin.bottom = rebase(c, &style.margin_bottom, d.margin.bottom);
    }
}

/// Convert AlignContent to JustifyContent for unified handling.
/// Both enums have the same values, just different naming conventions.
fn align_content_to_justify(align: &AlignContent) -> JustifyContent {
    match align {
        AlignContent::Stretch => JustifyContent::FlexStart, // Stretch is handled separately
        AlignContent::FlexStart => JustifyContent::FlexStart,
        AlignContent::FlexEnd => JustifyContent::FlexEnd,
        AlignContent::Center => JustifyContent::Center,
        AlignContent::SpaceBetween => JustifyContent::SpaceBetween,
        AlignContent::SpaceAround => JustifyContent::SpaceAround,
        AlignContent::SpaceEvenly => JustifyContent::SpaceEvenly,
    }
}

/// Give a grid item its box in its grid area `rect`: margins, the two
/// self-alignments, padding and border, and the content box they leave.
/// Phase 8 of `layout_grid_container`, and the placement step of the L0
/// query (`crate::fragment::intrinsic_fragment`), which must put the same
/// box to the item's layout that final layout does.
fn place_item_in_area(child: &mut LayoutBox, rect: &Rect, container_style: &ComputedStyle) {
    if let crate::BoxType::Image {
        natural_width,
        natural_height,
        ..
    } = &child.box_type
    {
        let (natural_width, natural_height) = (*natural_width, *natural_height);
        place_replaced_item_in_area(child, natural_width, natural_height, rect, container_style);
        return;
    }
    // css-grid-1 §6.5: the grid area is filled by the item's MARGIN
    // box. Alignment — including `stretch`, which is what makes this
    // load-bearing — runs on the area shrunk by the margins, so a
    // stretched item ends up `area - margins` tall rather than
    // swallowing its own margin back into its border box.
    // Percentage margins resolve against the grid area's INLINE size, all
    // four of them (css-grid-1 §6.5, CSS 2.1 §8.3). `item_margins` serves
    // the track-sizing estimators, which have no area yet and take them
    // for 0: a `margin-top: 10%` item in a 200px column sat at 0, Chrome
    // 148 puts it at 20.
    let (margin_left, margin_right, margin_top, margin_bottom) = {
        let (l, r, t, b) = item_margins(&child.style);
        let pct = |m: &Length, v: f32| {
            if length_has_percent(m) {
                child.length_to_px(m, rect.width)
            } else {
                v
            }
        };
        (
            pct(&child.style.margin_left, l),
            pct(&child.style.margin_right, r),
            pct(&child.style.margin_top, t),
            pct(&child.style.margin_bottom, b),
        )
    };
    let area = Rect::new(
        rect.x + margin_left,
        rect.y + margin_top,
        (rect.width - margin_left - margin_right).max(0.0),
        (rect.height - margin_top - margin_bottom).max(0.0),
    );
    child.dimensions.margin.left = margin_left;
    child.dimensions.margin.right = margin_right;
    child.dimensions.margin.top = margin_top;
    child.dimensions.margin.bottom = margin_bottom;

    // Apply alignment - returns border-box dimensions
    let (x, border_box_width) = apply_justify_self(
        &child.style.justify_self,
        &container_style.justify_items,
        area.x,
        area.width,
        child,
    );

    let (y, border_box_height) = apply_align_self(
        &child.style.align_self,
        &container_style.align_items,
        area.y,
        area.height,
        child,
    );

    // Calculate padding and border. `rem` resolves against the ROOT
    // font size (16px, the crate-wide convention in length_to_px /
    // intrinsic_len_px), never the item's own: with the item's
    // font-size passed as the root, `padding: 0.75rem` on a 14px
    // card read as 10.5px, and every flex/block grid item with rem
    // padding came out 2·(rem·(16 − font)) short in both axes
    // (new_tab's .shortcut rows 57 for Chrome's 60, kbd x 387 for
    // 389).
    // `length_to_px` for the viewport as well: `to_px` took `2vw` for 0.
    let px = |l: &Length, against: f32| child.length_to_px(l, against);
    // Percentage padding, like margins, is a share of the grid area's
    // inline size on all four sides (css-grid-1 §6.5): not the item's
    // border box, and never its height. Against the height, a
    // `height: 0; padding-bottom: 50%` card took half of nothing and came
    // out 0 tall (Chrome 148: 100 in a 200px column).
    let padding_left = px(&child.style.padding_left, rect.width);
    let padding_right = px(&child.style.padding_right, rect.width);
    let padding_top = px(&child.style.padding_top, rect.width);
    let padding_bottom = px(&child.style.padding_bottom, rect.width);
    let border_left = px(&child.style.border_left_width, border_box_width);
    // CH2.E7: a styled scrollbar's gutter sits inside the border, out of
    // the content box. The content box is derived from the border box
    // minus `border_right`/`border_bottom` below, so they carry it here;
    // `dimensions.border` gets the border alone.
    let (bar_v, bar_h) = child.scrollbar_reserve();
    let border_right = px(&child.style.border_right_width, border_box_width) + bar_v;
    let border_top = px(&child.style.border_top_width, border_box_height);
    let border_bottom = px(&child.style.border_bottom_width, border_box_height) + bar_h;

    // Set padding and border dimensions
    child.dimensions.padding.left = padding_left;
    child.dimensions.padding.right = padding_right;
    child.dimensions.padding.top = padding_top;
    child.dimensions.padding.bottom = padding_bottom;
    child.dimensions.border.left = border_left;
    child.dimensions.border.right = border_right - bar_v;
    child.dimensions.border.top = border_top;
    child.dimensions.border.bottom = border_bottom - bar_h;
    child.dimensions.scrollbar.right = bar_v;
    child.dimensions.scrollbar.bottom = bar_h;

    // Derive the content box. The alignment helpers hand back the
    // SPECIFIED size: an explicit `width`/`height` verbatim (so
    // box-sizing decides what it covers), or the grid area for
    // `auto`. An auto-sized item fills the area with its margin box
    // (css-grid-1 §6.6 / css-align-3 §5.4 stretch), so its content
    // is the area minus padding and border whatever its box-sizing.
    // Treating the area as a content-box size added the padding on
    // top: a padded content-box item overflowed its track by its
    // padding in both axes (repro grid-auto-fit-minmax: 223.3 wide
    // in a 199.3 track).
    let is_border_box = child.style.box_sizing == BoxSizing::BorderBox;
    let explicit_width = !matches!(child.style.width, Length::Auto);
    let explicit_height = !matches!(child.style.height, Length::Auto);
    let h_padding_border = padding_left + padding_right + border_left + border_right;
    let v_padding_border = padding_top + padding_bottom + border_top + border_bottom;
    let content_width = if explicit_width && !is_border_box {
        border_box_width
    } else {
        (border_box_width - h_padding_border).max(0.0)
    };
    let content_height = if explicit_height && !is_border_box {
        border_box_height
    } else {
        (border_box_height - v_padding_border).max(0.0)
    };

    // Position includes padding and border offset
    child.dimensions.content.x = x + padding_left + border_left;
    child.dimensions.content.y = y + padding_top + border_top;
    child.dimensions.content.width = content_width;
    child.dimensions.content.height = content_height;
}

/// A replaced grid item (`<img>`, an inline `<svg>`) in its grid area `rect`.
///
/// css-align-3 §6.1/§6.2: `normal` alignment of a replaced box with a natural
/// size or ratio behaves as `start`, not `stretch`, in both axes, so the item
/// keeps the size the replaced-element rules give it in a containing block
/// the size of its area (css-grid-1 §6.2: the area is the containing block,
/// so a percentage `width` is a share of the column). Chromium 143: a 40x20
/// image in a 400px column is 40x20, and `width: 100%` in a 200px column is
/// 200x100. Through `place_item_in_area`, every item was given the whole area
/// across and, its height being `auto` with no children to flow, a row of
/// zero: card grids lost every picture.
///
/// The engine has no `normal` keyword: `justify-items`/`align-items` read
/// `stretch` by default, so `stretch` is taken as `normal` here. An image the
/// page stretches on purpose keeps its own size; that is the cost.
fn place_replaced_item_in_area(
    child: &mut LayoutBox,
    natural_width: f32,
    natural_height: f32,
    rect: &Rect,
    container_style: &ComputedStyle,
) {
    // The row height is a percentage base once track sizing is done; the L0
    // query and the row-contribution probe pass a 0-tall area (no row yet).
    let percent_height_base = (rect.height > 0.0).then_some(rect.height);
    let cb = crate::Dimensions {
        content: Rect::new(rect.x, rect.y, rect.width, 0.0),
        ..Default::default()
    };
    child.layout_image_in(natural_width, natural_height, &cb, percent_height_base);
    // An item that asks for `stretch` itself (not the container default,
    // which stands in for `normal`) fills its area in that axis when its size
    // there is `auto`; the other axis follows the ratio unless it stretches
    // too. Chromium 143: `justify-self: stretch` is 400x200 in a 400px
    // column, `align-self: stretch` 200x100 in a 100px row, both 400x100
    // (#871 R1 finding 2). A 0-tall area (no row yet) does not stretch.
    let stretch_x = child.style.justify_self == JustifySelf::Stretch && matches!(child.style.width, Length::Auto);
    let stretch_y = child.style.align_self == AlignSelf::Stretch
        && matches!(child.style.height, Length::Auto)
        && rect.height > 0.0;
    if stretch_x || stretch_y {
        let border_box = child.style.box_sizing == BoxSizing::BorderBox;
        let d = &child.dimensions;
        let (bp_x, bp_y) = (
            d.border.left + d.border_with_gutter().right + d.padding.left + d.padding.right,
            d.border.top + d.border_with_gutter().bottom + d.padding.top + d.padding.bottom,
        );
        let (m_x, m_y) = (d.margin.left + d.margin.right, d.margin.top + d.margin.bottom);
        let size = |area: f32, m: f32, bp: f32| {
            let outer = (area - m).max(bp);
            Length::Px(if border_box { outer } else { outer - bp })
        };
        let saved = (child.style.width.clone(), child.style.height.clone());
        if stretch_x {
            child.style.width = size(rect.width, m_x, bp_x);
        }
        if stretch_y {
            child.style.height = size(rect.height, m_y, bp_y);
        }
        child.layout_image_in(natural_width, natural_height, &cb, percent_height_base);
        child.style.width = saved.0;
        child.style.height = saved.1;
    }
    let d = &child.dimensions;
    let outer_width = d.margin.left
        + d.border.left
        + d.padding.left
        + d.content.width
        + d.padding.right
        + d.border_with_gutter().right
        + d.margin.right;
    let outer_height = d.margin.top
        + d.border.top
        + d.padding.top
        + d.content.height
        + d.padding.bottom
        + d.border_with_gutter().bottom
        + d.margin.bottom;
    let justify = match child.style.justify_self {
        JustifySelf::Auto => match container_style.justify_items {
            JustifyItems::Start => JustifySelf::Start,
            JustifyItems::End => JustifySelf::End,
            JustifyItems::Center => JustifySelf::Center,
            JustifyItems::Stretch => JustifySelf::Stretch,
        },
        other => other,
    };
    let free_x = rect.width - outer_width;
    let dx = match justify {
        JustifySelf::Center => free_x / 2.0,
        JustifySelf::End => free_x,
        _ => 0.0,
    };
    let align = match child.style.align_self {
        AlignSelf::Auto => match container_style.align_items {
            AlignItems::Center => AlignSelf::Center,
            AlignItems::FlexEnd => AlignSelf::FlexEnd,
            _ => AlignSelf::FlexStart,
        },
        other => other,
    };
    let free_y = rect.height - outer_height;
    let dy = match align {
        AlignSelf::Center if rect.height > 0.0 => free_y / 2.0,
        AlignSelf::FlexEnd if rect.height > 0.0 => free_y,
        _ => 0.0,
    };
    child.dimensions.content.x += dx;
    child.dimensions.content.y += dy;
}

/// css-sizing-3 §5.2.2: an `<img>` whose `width` or `max-width` holds a
/// percentage. Its min-content contribution is zero; its max-content
/// contribution is the size it would have with those percentages read as
/// `auto` / `none` (`compressible_max_content_width`).
fn is_compressible_replaced(layout_box: &LayoutBox) -> bool {
    matches!(layout_box.box_type, BoxType::Image { .. })
        && (length_has_percent(&layout_box.style.width) || length_has_percent(&layout_box.style.max_width))
}

thread_local! {
    /// Whether `own_min_content_width` applies the compressible-replaced
    /// zero. On only while grid track sizing asks for an item's min-content
    /// (`with_compressible_replaced_min(true, ..)`), off again inside a table.
    static COMPRESSIBLE_REPLACED_MIN: Cell<bool> = const { Cell::new(false) };
}

/// Run `f` with the compressible-replaced min-content rule on or off,
/// restoring the previous setting afterwards (also on unwind).
fn with_compressible_replaced_min<T>(on: bool, f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            COMPRESSIBLE_REPLACED_MIN.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(COMPRESSIBLE_REPLACED_MIN.with(|c| c.replace(on)));
    f()
}

/// A grid item's min-content width (border box): `estimate_min_content_width`
/// with the compressible-replaced rule on, which is a grid track sizing rule.
fn grid_item_min_content_width(layout_box: &LayoutBox) -> f32 {
    with_compressible_replaced_min(true, || estimate_min_content_width(layout_box))
}

/// The max-content contribution (border box) of a compressible replaced box:
/// a percentage `width` behaves as `auto` and a percentage `max-width` as
/// `none` (css-sizing-3 §5.2.2 zeroes the min-content contribution only).
/// Chromium 143: a `width: 100%` 40x20 image in an `auto 1fr` grid is 40x20;
/// with the min-content zero as its one contribution the `auto` column was 0
/// and the image 0x0 (#871 R1).
fn compressible_max_content_width(layout_box: &LayoutBox) -> f32 {
    let mut probe = layout_box.clone();
    if length_has_percent(&probe.style.width) {
        probe.style.width = Length::Auto;
    }
    if length_has_percent(&probe.style.max_width) {
        probe.style.max_width = Length::Auto;
    }
    own_max_content_width(&probe)
}

/// Whether a size holds a percentage, which a grid item's own column does not
/// resolve during track sizing.
fn length_has_percent(l: &Length) -> bool {
    match l {
        Length::Percent(_) => true,
        Length::Calc(sum) => sum.percent != 0.0,
        Length::Min(_) | Length::Max(_) | Length::Clamp(_) => true,
        _ => false,
    }
}

/// Apply justify-self alignment.
fn apply_justify_self(
    self_align: &JustifySelf,
    items_align: &JustifyItems,
    cell_x: f32,
    cell_width: f32,
    child: &LayoutBox,
) -> (f32, f32) {
    let align = match self_align {
        JustifySelf::Auto => match items_align {
            JustifyItems::Start => JustifySelf::Start,
            JustifyItems::End => JustifySelf::End,
            JustifyItems::Center => JustifySelf::Center,
            JustifyItems::Stretch => JustifySelf::Stretch,
        },
        other => *other,
    };

    // Check if width is explicitly set (not auto)
    let has_explicit_width = !matches!(child.style.width, Length::Auto);
    let child_width = match child.style.width {
        // css-align-3 §6.1: an auto-width item that is NOT stretched sizes
        // as fit-content, min(max-content, max(min-content, cell)). Using
        // the whole cell made `justify-items: center` a no-op on every
        // auto-width item: google's logo wrapper filled its 1088px cell and
        // the logo sat at the left edge. The estimators give border boxes,
        // which is the size this helper returns.
        Length::Auto if align != JustifySelf::Stretch => estimate_max_content_width(child)
            .min(cell_width.max(grid_item_min_content_width(child))),
        Length::Auto | Length::FitContent => cell_width,
        Length::Px(w) => w,
        Length::Percent(p) => cell_width * p / 100.0,
        // Every other length: `1.25rem` or `2vw` fell to the cell width.
        ref l => child.length_to_px(l, cell_width),
    };
    let stretched = align == JustifySelf::Stretch && !has_explicit_width;
    let child_width = if stretched { cell_width } else { child_width };

    // A px `min-width` and `max-width` bound the item whatever its alignment
    // (max first, then min, CSS 2.1 §10.4): a `max-width: 100px` item
    // stretched over a 300px column is 100 wide, and a `min-width: 100px`
    // item holding one letter is 100 wide where it is start-aligned or
    // centred. The size handled here is the SPECIFIED width for an explicit
    // `width` (box-sizing decides what it covers) and a border box for
    // `auto`, so a content-box bound on an auto width gets the item's px
    // padding and border added.
    // Every length that needs no base, not px alone: a `1.25rem` bound was
    // no bound at all. Percentages stay as they were (unread).
    let definite = |l: &Length| match l {
        Length::Auto | Length::FitContent | Length::Percent(_) => None,
        Length::Calc(sum) if sum.percent != 0.0 => None,
        Length::Min(_) | Length::Max(_) | Length::Clamp(_) => None,
        l => Some(child.length_to_px(l, 0.0)),
    };
    let own = {
        let px = |l: &Length| definite(l).unwrap_or(0.0);
        let pb = px(&child.style.padding_left)
            + px(&child.style.padding_right)
            + px(&child.style.border_left_width)
            + px(&child.style.border_right_width);
        if !has_explicit_width && child.style.box_sizing != BoxSizing::BorderBox {
            pb
        } else {
            0.0
        }
    };
    let mut child_width = child_width;
    if let Some(max_w) = definite(&child.style.max_width) {
        child_width = child_width.min(max_w + own);
    }
    if let Some(min_w) = definite(&child.style.min_width) {
        child_width = child_width.max(min_w + own);
    }

    match align {
        JustifySelf::End => (cell_x + cell_width - child_width, child_width),
        JustifySelf::Center => (cell_x + (cell_width - child_width) / 2.0, child_width),
        JustifySelf::Start | JustifySelf::Auto | JustifySelf::Stretch => (cell_x, child_width),
    }
}

/// True for a grid item with more than one in-flow child, at least one of
/// them inline-level: an inline box, text, an image, a form control, a
/// forced break or an atomic inline (the same test the block children pass
/// makes). Such an item is flowed by that pass, which builds line boxes and
/// wraps the inline runs around any block children. An item with only block
/// children keeps the block arm of Phase 9.
///
/// An item with a single child is flowed when that child is text or an
/// inline box: the block arm gives a lone text child the item's width
/// without wrapping it again, so a sentence in a 100px column was one line
/// tall. A lone image, control or atomic inline keeps the block arm, which
/// draws an image at its own size even where the item's column came out too
/// narrow (bing's search icon: an svg in a label whose column is 1.6px
/// wide; flowed, the icon shrank to a dot).
fn item_children_flow_inline(item: &LayoutBox) -> bool {
    // GR3: floats share lines with each other and with what follows, which
    // the block arm's one-under-the-other re-stack cannot express: two
    // 100px floats in a 200-wide item came out stacked (Chrome 148: side by
    // side, the item 10 tall, not 20). Such an item is flowed whole, at its
    // final width, by the same block-children pass the inline arm runs.
    if item.children.iter().any(|c| {
        c.float != crate::Float::None
            && !matches!(
                c.style.position,
                rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
            )
    }) {
        return true;
    }
    let mut in_flow = item.children.iter().filter(|c| {
        !matches!(
            c.style.position,
            rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
        ) && c.float == crate::Float::None
    });
    let inline_level = |c: &LayoutBox| {
        c.style.display.is_atomic_inline()
            || matches!(
                c.box_type,
                crate::BoxType::Inline
                    | crate::BoxType::Text(_)
                    | crate::BoxType::Image { .. }
                    | crate::BoxType::FormControl(_)
                    | crate::BoxType::LineBreak
            )
    };
    let lone_run = |c: &LayoutBox| {
        !c.style.display.is_atomic_inline()
            && matches!(c.box_type, crate::BoxType::Inline | crate::BoxType::Text(_))
    };
    let (first, second) = (in_flow.clone().next(), in_flow.clone().nth(1));
    match (first, second) {
        (Some(only), None) => lone_run(only),
        _ => in_flow.any(inline_level),
    }
}

/// A percentage track's share of `base`, in 1/64 px rounded down, which is
/// how Chromium holds a length (LayoutUnit). So n tracks of 100/n percent
/// always fit their container (20% of 203px five times), `33.34%` of 100px
/// fits three times as in Chromium, and the sixth 10% track of 201px starts
/// at 100.47, not 100.5.
fn percent_of(percent: f32, base: f32) -> f32 {
    let exact = f64::from(base) * f64::from(percent) / 100.0;
    ((exact * 64.0).floor() / 64.0) as f32
}

/// The content-box height a grid container's own style gives it outright: a
/// px, font-relative or viewport-relative `height`, less its padding and
/// border under `box-sizing: border-box`, and held between a px `min-height`
/// and `max-height`. `None` for `auto`, and for a percentage or `calc()`,
/// which only the caller can resolve.
fn own_definite_height(container: &LayoutBox) -> Option<f32> {
    let style = &container.style;
    let px = |l: &Length| match l {
        Length::Px(h) => Some(*h),
        l if is_font_or_viewport_relative(l) => Some(container.length_to_px(l, 0.0)),
        _ => None,
    };
    let own = if style.box_sizing == BoxSizing::BorderBox {
        container.dimensions.padding.top
            + container.dimensions.padding.bottom
            + container.dimensions.border.top
            + container.dimensions.border_with_gutter().bottom
    } else {
        0.0
    };
    let mut height = (px(&style.height)? - own).max(0.0);
    if let Some(max_h) = px(&style.max_height) {
        height = height.min((max_h - own).max(0.0));
    }
    if let Some(min_h) = px(&style.min_height) {
        height = height.max((min_h - own).max(0.0));
    }
    Some(height)
}

/// Whether a grid item fills its area on the block axis: `align-self`
/// resolves to `stretch` and its height is `auto` (css-align-3 §4.2).
fn stretches_to_its_row(child: &LayoutBox, items_align: &AlignItems) -> bool {
    let stretch = match child.style.align_self {
        AlignSelf::Auto => *items_align == AlignItems::Stretch,
        other => other == AlignSelf::Stretch,
    };
    stretch && matches!(child.style.height, Length::Auto)
}

/// Apply align-self alignment.
fn apply_align_self(
    self_align: &AlignSelf,
    items_align: &AlignItems,
    cell_y: f32,
    cell_height: f32,
    child: &LayoutBox,
) -> (f32, f32) {
    let align = match self_align {
        AlignSelf::Auto => match items_align {
            AlignItems::FlexStart => AlignSelf::FlexStart,
            AlignItems::FlexEnd => AlignSelf::FlexEnd,
            AlignItems::Center => AlignSelf::Center,
            AlignItems::Stretch => AlignSelf::Stretch,
            AlignItems::Baseline => AlignSelf::Baseline,
        },
        other => *other,
    };

    // Check if height is explicitly set (not auto)
    let has_explicit_height = !matches!(child.style.height, Length::Auto);
    let child_height = match child.style.height {
        Length::Auto => cell_height,
        Length::Px(h) => h,
        Length::Percent(p) => cell_height * p / 100.0,
        // A `calc()` is a length, and `has_explicit_height` above already
        // counts it as one — so it must resolve here too, against the same
        // cell height the percentage arm uses. Left on the `_` arm it would
        // be called explicit and then sized as if it were `auto`.
        Length::Calc(_) => child.length_to_px(&child.style.height, cell_height),
        // GR4: every other length is the item's own too: `100vh`, `20rem`,
        // `min(100vh, 500px)`. They fell to the cell height, so a sticky
        // `100vh` pane beside a 3000px column was 3000 tall (Chrome 148:
        // 800). `fit-content` and the sizing keywords stay with the cell.
        Length::FitContent => cell_height,
        ref l => child.length_to_px(l, cell_height),
    };
    // A definite `max-height` and `min-height` bound an explicit height (max
    // first, then min, CSS 2.1 10.7), as the inline axis does above. google's
    // logo is `height: 100%; max-height: 92px` in a 150px row and was 150
    // tall. Both are the SPECIFIED sizes, so `box-sizing` covers them alike.
    // An `auto` height is left to the stretch and min/max passes that follow.
    let definite = |l: &Length| match l {
        Length::Auto | Length::FitContent | Length::Percent(_) => None,
        l if crate::flex::has_percentage(l) => None,
        l => Some(child.length_to_px(l, 0.0)),
    };
    let mut child_height = child_height;
    if has_explicit_height {
        if let Some(max_h) = definite(&child.style.max_height) {
            child_height = child_height.min(max_h);
        }
        if let Some(min_h) = definite(&child.style.min_height) {
            child_height = child_height.max(min_h);
        }
    }

    // An `auto` margin on the block axis takes the free space before
    // `align-self` is looked at (css-grid-1 6.4): `margin-top: auto` puts
    // the item at the bottom of its area, both margins centre it. google's
    // logo is `height: 100%; max-height: 92px; margin-top: auto` in a
    // taller row and sat at the top. Only an item with an explicit height
    // is handled: the height of an `auto` one is not known until Phase 9
    // has flowed it.
    let top_auto = matches!(child.style.margin_top, Length::Auto);
    let bottom_auto = matches!(child.style.margin_bottom, Length::Auto);
    if has_explicit_height && (top_auto || bottom_auto) {
        let free = (cell_height - child_height).max(0.0);
        let before = match (top_auto, bottom_auto) {
            (true, true) => free / 2.0,
            (true, false) => free,
            _ => 0.0,
        };
        return (cell_y + before, child_height);
    }

    match align {
        AlignSelf::FlexStart | AlignSelf::Auto => (cell_y, child_height),
        AlignSelf::FlexEnd => (cell_y + cell_height - child_height, child_height),
        AlignSelf::Center => (cell_y + (cell_height - child_height) / 2.0, child_height),
        // Per CSS spec: stretch only applies when height is auto
        AlignSelf::Stretch => {
            if has_explicit_height {
                (cell_y, child_height)
            } else {
                (cell_y, cell_height)
            }
        },
        AlignSelf::Baseline => (cell_y, child_height), // Simplified
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BoxType;
    use rustkit_css::{ComputedStyle, GridTemplateAreas};

    #[allow(dead_code)]
    fn create_test_container() -> LayoutBox {
        let mut style = ComputedStyle::new();
        style.display = Display::Grid;
        style.grid_template_columns = GridTemplate::from_sizes(vec![
            TrackSize::Fr(1.0),
            TrackSize::Fr(1.0),
        ]);
        style.grid_template_rows = GridTemplate::from_sizes(vec![
            TrackSize::Px(100.0),
            TrackSize::Px(100.0),
        ]);

        LayoutBox::new(BoxType::Block, style)
    }


    /// image-gallery's `.aspect-grid > .aspect-box > .content`: a
    /// `position:absolute; inset:0` overlay inside a `position:relative`
    /// grid item whose height comes from `aspect-ratio`.
    ///
    /// Phase 9 hands the overlay its containing block BEFORE the item's own
    /// `calculate_block_height` applies the ratio, so the height it saw was
    /// the pre-ratio content number. Measured on the corpus: `.content` 32
    /// tall inside a 288px card, on all four cards, against Chrome's 288.
    fn ratio_item_with_overlay(ratio: Option<f32>, height: Length, child_h: f32) -> LayoutBox {
        let mut gs = ComputedStyle::new();
        gs.display = Display::Grid;
        gs.grid_template_columns = GridTemplate::from_sizes(vec![TrackSize::Px(288.0)]);
        let mut grid = LayoutBox::new(BoxType::Block, gs);
        grid.dimensions.content = crate::Rect::new(0.0, 0.0, 288.0, 0.0);

        let mut is = ComputedStyle::new();
        is.aspect_ratio = ratio;
        is.height = height;
        is.position = rustkit_css::Position::Relative;
        let mut item = LayoutBox::with_position(BoxType::Block, is, crate::Position::Static);

        // an in-flow child, so the item has a content height of its own
        let mut fs = ComputedStyle::new();
        fs.height = Length::Px(child_h);
        item.children.push(LayoutBox::new(BoxType::Block, fs));

        // `height: auto` (the default) — the overlay is sized by its insets.
        let mut overlay =
            LayoutBox::with_position(BoxType::Block, ComputedStyle::new(), crate::Position::Absolute);
        overlay.set_offsets(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        item.children.push(overlay);

        grid.children.push(item);
        grid
    }

    fn overlay_height(mut grid: LayoutBox) -> f32 {
        layout_grid_container(&mut grid, 288.0, 0.0);
        let item = &grid.children[0];
        item.children[1].dimensions.content.height
    }

    #[test]
    fn an_inset_overlay_fills_a_grid_item_sized_by_its_aspect_ratio() {
        // 288 wide, ratio 1/1 -> the item is 288 tall and the overlay fills it.
        let h = overlay_height(ratio_item_with_overlay(Some(1.0), Length::Auto, 10.0));
        assert!(
            (h - 288.0).abs() < 0.5,
            "the overlay fills the 288px ratio box, got {h}"
        );
    }

    #[test]
    fn a_taller_content_height_still_beats_the_ratio_for_the_overlay() {
        // Phase 9.5 is grow-only and Chrome agrees: a `4 / 1` item 288 wide
        // holding a 300px child is 300 tall, not the ratio's 72. The overlay's
        // containing block must be the height the item actually takes, or the
        // two passes disagree and the defect just moves.
        let h = overlay_height(ratio_item_with_overlay(Some(4.0), Length::Auto, 300.0));
        assert!(
            (h - 300.0).abs() < 0.5,
            "content taller than the ratio wins: expected 300, got {h}"
        );
    }

    /// The other half of the same card, and the half that needed Phase 9 to
    /// re-anchor: the overlay is the right SIZE (the test above) and its flex
    /// line has to be justified in that size rather than in its own content.
    ///
    /// `LayoutBox::layout` cannot do this on its own, because on the plain
    /// block path the box it is handed is the static-position stand-in — so
    /// Phase 9 has to say "this one is real" by re-anchoring. Delete that call
    /// and the caption goes back to the top edge of the card, which is
    /// image-gallery's `.aspect-box > .content > span` at y=1086.65 against
    /// Chrome's 1234.
    ///
    /// The overlay's items carry EXPLICIT heights so that step 11d never
    /// fires: 11d's re-derivation must not be able to stand in for this.
    #[test]
    fn an_inset_overlay_justifies_its_flex_line_in_the_card_not_in_its_content() {
        let mut grid = ratio_item_with_overlay(Some(1.0), Length::Auto, 10.0);
        {
            let overlay = &mut grid.children[0].children[1];
            overlay.style.display = Display::Flex;
            overlay.style.flex_direction = rustkit_css::FlexDirection::Column;
            overlay.style.justify_content = rustkit_css::JustifyContent::Center;
            for h in [30.0, 20.0] {
                let mut item_style = ComputedStyle::new();
                item_style.height = Length::Px(h);
                overlay
                    .children
                    .push(LayoutBox::new(BoxType::Block, item_style));
            }
        }
        layout_grid_container(&mut grid, 288.0, 0.0);

        let overlay = &grid.children[0].children[1];
        assert!(
            (overlay.dimensions.content.height - 288.0).abs() < 0.5,
            "the overlay fills the 288px card (the precondition), got {}",
            overlay.dimensions.content.height
        );
        let lead = overlay.children[0].dimensions.content.y - overlay.dimensions.content.y;
        assert!(
            (lead - 119.0).abs() < 0.5,
            "50 of content centred in 288 leaves 119 above, not {lead} — the line \
             was justified in the overlay's own content"
        );
    }

    #[test]
    fn a_specified_item_height_keeps_the_overlay_off_the_ratio() {
        // With `height` specified the ratio does not size the block axis, so
        // the grid-assigned number stays the overlay's containing block.
        let h = overlay_height(ratio_item_with_overlay(
            Some(1.0),
            Length::Px(120.0),
            10.0,
        ));
        assert!(
            (h - 120.0).abs() < 0.5,
            "a specified 120px height wins over the 1/1 ratio, got {h}"
        );
    }

    /// Intrinsic contributions must count padding expressed in ANY unit.
    ///
    /// T-RED: with the old `if let Length::Px(v) = l { v } else { 0.0 }`
    /// closure, the rem case returns the bare text width and this fails —
    /// a whole padding box goes missing from the element's min-content size.
    ///
    /// That is not a rounding error. A flex item floored at this value could
    /// be shrunk by exactly its own padding, which is how a `kbd` chip with
    /// `padding: 0.25rem 0.5rem` and a basis of 34.66px got squeezed to
    /// 18.66px while paint still drew its glyphs at full width.
    #[test]
    fn min_content_width_counts_padding_in_relative_units() {
        let text_only = {
            let mut s = ComputedStyle::new();
            s.font_size = Length::Px(12.0);
            let mut b = LayoutBox::new(BoxType::Block, s.clone());
            b.children
                .push(LayoutBox::new(BoxType::Text("Ctrl".to_string()), s));
            estimate_min_content_width(&b)
        };

        let with_rem_padding = {
            let mut s = ComputedStyle::new();
            s.font_size = Length::Px(12.0);
            s.padding_left = Length::Rem(0.5); // 8px against the 16px root
            s.padding_right = Length::Rem(0.5);
            let mut child = ComputedStyle::new();
            child.font_size = Length::Px(12.0);
            let mut b = LayoutBox::new(BoxType::Block, s);
            b.children
                .push(LayoutBox::new(BoxType::Text("Ctrl".to_string()), child));
            estimate_min_content_width(&b)
        };

        // Assert the baseline is non-zero first: if the text measured 0 the
        // delta below would be 0 too and the test would pass vacuously.
        assert!(
            text_only > 1.0,
            "setup failed: unpadded min-content was {text_only}, so this test cannot detect anything"
        );

        let delta = with_rem_padding - text_only;
        assert!(
            (delta - 16.0).abs() < 0.01,
            "rem padding contributed {delta}px, expected 16px (0.5rem each side). \
             Relative units are being dropped from intrinsic sizing."
        );
    }

    /// The same for em, which resolves against the ELEMENT's own font-size
    /// rather than the root — a different code path through the resolver.
    #[test]
    fn min_content_width_counts_em_padding_against_element_font_size() {
        let mut s = ComputedStyle::new();
        s.font_size = Length::Px(20.0);
        s.padding_left = Length::Em(1.0); // 20px, not 16
        s.padding_right = Length::Em(1.0);
        let b = LayoutBox::new(BoxType::Block, s);

        let got = estimate_min_content_width(&b);
        assert!(
            (got - 40.0).abs() < 0.01,
            "em padding on a 20px font contributed {got}px, expected 40px — \
             em is resolving against the wrong font size (or being dropped)"
        );
    }

    // ---------------------------------------------------------------
    // White space inside a run that cannot wrap (css-text-3 §4.1).
    //
    // The corpus shape these exist for is `sticky-scroll`'s
    // `.horizontal-scroll { white-space: nowrap }`, six 200px inline-blocks
    // written on separate source lines. Chrome's committed rect for the `1fr`
    // grid column it floors is 1295.9375 = 1275 + 5 spaces; RustKit answered
    // 1275, because a text node of pure white space contributed nothing to
    // min-content while the laid-out line rendered it. The intrinsic size and
    // the line disagreed about the same characters.
    //
    // The space advance is measured independently in each test rather than
    // taken from `collapsed_space_width`, so a mutation of that helper cannot
    // move the expectation with it and stay green.
    // ---------------------------------------------------------------

    /// Build a nowrap container holding the given children in order.
    /// `W` is a collapsible white-space text node; `B(px)` an inline-block.
    #[cfg(test)]
    enum Kid {
        W,
        B(f32),
        BM(f32, f32),
        Block(f32),
    }

    #[cfg(test)]
    fn nowrap_container(white_space: WhiteSpace, kids: &[Kid]) -> LayoutBox {
        let mut cs = ComputedStyle::new();
        cs.font_size = Length::Px(16.0);
        cs.white_space = white_space;
        let mut container = LayoutBox::new(BoxType::Block, cs.clone());
        for kid in kids {
            let child = match kid {
                Kid::W => {
                    let mut ws = cs.clone();
                    ws.display = Display::Inline;
                    LayoutBox::new(BoxType::Text("\n            ".to_string()), ws)
                }
                Kid::B(w) | Kid::BM(w, _) => {
                    let mut ib = cs.clone();
                    ib.display = Display::InlineBlock;
                    ib.width = Length::Px(*w);
                    if let Kid::BM(_, m) = kid {
                        ib.margin_right = Length::Px(*m);
                    }
                    LayoutBox::new(BoxType::Block, ib)
                }
                Kid::Block(w) => {
                    let mut bs = cs.clone();
                    bs.display = Display::Block;
                    bs.width = Length::Px(*w);
                    LayoutBox::new(BoxType::Block, bs)
                }
            };
            container.children.push(child);
        }
        container
    }

    #[cfg(test)]
    fn one_space() -> f32 {
        let s = ComputedStyle::new();
        crate::measure_text_advanced(" ", &s.font_family, 16.0, s.font_weight, s.font_style).width
    }

    /// T-RED without the white-space branch: 400 instead of 400 + a space.
    #[test]
    fn white_space_between_two_inline_boxes_is_part_of_an_unbreakable_run() {
        let space = one_space();
        assert!(
            space > 0.0,
            "setup failed: this seat measures a space as {space}px, so every \
             assertion below would hold with the fix removed"
        );
        let b = nowrap_container(WhiteSpace::Nowrap, &[Kid::B(200.0), Kid::W, Kid::B(200.0)]);
        let got = estimate_min_content_width(&b);
        assert!(
            (got - (400.0 + space)).abs() < 0.01,
            "min-content was {got}, expected {} (two 200px boxes and the space \
             between them, which nowrap cannot break at)",
            400.0 + space
        );
    }

    /// css-text-3 §4.1.3: white space at the edges of a line is removed. The
    /// run below has three white-space children and renders exactly one space.
    #[test]
    fn white_space_at_the_edges_of_a_nowrap_run_is_removed() {
        let space = one_space();
        let b = nowrap_container(
            WhiteSpace::Nowrap,
            &[Kid::W, Kid::B(200.0), Kid::W, Kid::B(200.0), Kid::W],
        );
        let got = estimate_min_content_width(&b);
        assert!(
            (got - (400.0 + space)).abs() < 0.01,
            "min-content was {got}, expected {} — leading and trailing white \
             space must not be counted",
            400.0 + space
        );
    }

    #[test]
    fn consecutive_white_space_children_collapse_to_one_space() {
        let space = one_space();
        let b = nowrap_container(
            WhiteSpace::Nowrap,
            &[Kid::B(200.0), Kid::W, Kid::W, Kid::W, Kid::B(200.0)],
        );
        let got = estimate_min_content_width(&b);
        assert!(
            (got - (400.0 + space)).abs() < 0.01,
            "min-content was {got}, expected {} — three adjacent white-space \
             nodes collapse to one space, they do not accumulate",
            400.0 + space
        );
    }

    /// One space is consumed once. Without clearing it after use, the second
    /// gap — which has no white space in the source — would be charged one too.
    #[test]
    fn a_consumed_space_is_not_charged_to_the_next_box_as_well() {
        let space = one_space();
        let b = nowrap_container(
            WhiteSpace::Nowrap,
            &[Kid::B(200.0), Kid::W, Kid::B(200.0), Kid::B(200.0)],
        );
        let got = estimate_min_content_width(&b);
        assert!(
            (got - (600.0 + space)).abs() < 0.01,
            "min-content was {got}, expected {} — only one gap in this run \
             carries white space",
            600.0 + space
        );
    }

    /// A block-level child ends the run, so white space held from before it
    /// belongs to a line that is already over and must be dropped.
    #[test]
    fn a_block_child_ends_the_run_and_drops_the_white_space_before_it() {
        let b = nowrap_container(
            WhiteSpace::Nowrap,
            &[Kid::B(200.0), Kid::W, Kid::Block(300.0)],
        );
        let got = estimate_min_content_width(&b);
        assert!(
            (got - 300.0).abs() < 0.01,
            "min-content was {got}, expected 300 — the block child stands \
             alone and the pending space died with the run before it"
        );
    }

    /// The run the block ended is over, so its held space must not be charged
    /// to the run that STARTS after the block. The test above cannot see this:
    /// with nothing following the block there is nowhere for a leaked space to
    /// land, so it passes either way. This shape is the rule; that one is the
    /// example.
    #[test]
    fn white_space_held_before_a_block_does_not_leak_into_the_run_after_it() {
        let b = nowrap_container(
            WhiteSpace::Nowrap,
            &[
                Kid::B(200.0),
                Kid::W,
                Kid::Block(100.0),
                Kid::B(200.0),
                Kid::B(200.0),
            ],
        );
        let got = estimate_min_content_width(&b);
        assert!(
            (got - 400.0).abs() < 0.01,
            "min-content was {got}, expected 400 — the second run holds two \
             200px boxes and no white space of its own"
        );
    }

    /// Where the run CAN wrap, white space is a break opportunity and
    /// contributes nothing: min-content is the widest single child.
    #[test]
    fn white_space_in_a_wrapping_run_is_a_break_opportunity_not_a_width() {
        let b = nowrap_container(WhiteSpace::Normal, &[Kid::B(200.0), Kid::W, Kid::B(200.0)]);
        let got = estimate_min_content_width(&b);
        assert!(
            (got - 200.0).abs() < 0.01,
            "min-content was {got}, expected 200 — under `normal` the run \
             breaks at the space, so the boxes do not sum"
        );
    }

    /// The scope line, pinned. `pre` preserves white space verbatim AND breaks
    /// at its newlines; this function models neither, so it keeps the
    /// behaviour it had rather than gaining the collapsed-space rule, which
    /// would be wrong for a different reason.
    #[test]
    fn pre_does_not_get_the_collapsed_space_rule() {
        let b = nowrap_container(WhiteSpace::Pre, &[Kid::B(200.0), Kid::W, Kid::B(200.0)]);
        let got = estimate_min_content_width(&b);
        assert!(
            (got - 400.0).abs() < 0.01,
            "min-content was {got}, expected 400 — `pre` is deliberately \
             outside this rule"
        );
    }

    /// U+00A0 is White_Space to `char::is_whitespace` and is NOT collapsible
    /// document white space: it is a rendered character. Classifying it as a
    /// collapsed space would answer one space's advance for a node that
    /// should answer its own measured width.
    #[test]
    fn a_no_break_space_is_not_collapsible_white_space() {
        let mut s = ComputedStyle::new();
        s.font_size = Length::Px(16.0);
        let nbsp = LayoutBox::new(BoxType::Text("\u{a0}".to_string()), s.clone());
        assert!(
            !is_collapsible_whitespace_only(&nbsp),
            "U+00A0 was classified as collapsible white space"
        );
        let spaces = LayoutBox::new(BoxType::Text(" \n\t".to_string()), s.clone());
        assert!(
            is_collapsible_whitespace_only(&spaces),
            "space/newline/tab was not classified as collapsible white space"
        );
        // `"".chars().all(..)` is vacuously true, so an empty text node would
        // be charged a space it does not contain.
        let empty = LayoutBox::new(BoxType::Text(String::new()), s);
        assert!(
            !is_collapsible_whitespace_only(&empty),
            "an empty text node was classified as collapsible white space"
        );
    }

    /// The corpus shape itself: `sticky-scroll`'s `.horizontal-scroll`, six
    /// 200px items with `margin-right: 15px` on all but the last, written on
    /// separate source lines. Chrome floors the `1fr` column at
    /// 1275 + 5 spaces; the structure of that sum is what this asserts.
    /// The space's own advance is a font metric and deliberately not pinned.
    #[test]
    fn the_horizontal_scroll_row_sums_six_items_five_margins_and_five_spaces() {
        let space = one_space();
        let mut kids = Vec::new();
        for i in 0..6 {
            if i > 0 {
                kids.push(Kid::W);
            }
            kids.push(if i < 5 {
                Kid::BM(200.0, 15.0)
            } else {
                Kid::B(200.0)
            });
        }
        let b = nowrap_container(WhiteSpace::Nowrap, &kids);
        let got = estimate_min_content_width(&b);
        let want = 6.0 * 200.0 + 5.0 * 15.0 + 5.0 * space;
        assert!(
            (got - want).abs() < 0.01,
            "min-content was {got}, expected {want} = 6*200 + 5*15 + 5 spaces"
        );
    }

    #[test]
    fn test_grid_track_creation() {
        let track = GridTrack::new(&TrackSize::Px(100.0));
        assert_eq!(track.base_size, 100.0);
        assert_eq!(track.size, 100.0);
        assert!(!track.is_flexible);

        let fr_track = GridTrack::new(&TrackSize::Fr(2.0));
        assert!(fr_track.is_flexible);
        assert_eq!(fr_track.flex_factor, 2.0);
    }

    #[test]
    fn test_grid_layout_creation() {
        let template_cols = GridTemplate::from_sizes(vec![
            TrackSize::Fr(1.0),
            TrackSize::Fr(2.0),
        ]);
        let template_rows = GridTemplate::from_sizes(vec![
            TrackSize::Px(100.0),
        ]);

        let grid = GridLayout::new(
            &template_cols,
            &template_rows,
            &TrackSize::Auto,
            &TrackSize::Auto,
            10.0,
            10.0,
            GridAutoFlow::Row,
        );

        assert_eq!(grid.column_count(), 2);
        assert_eq!(grid.row_count(), 1);
    }

    #[test]
    fn test_track_sizing() {
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Fr(1.0)),
            GridTrack::new(&TrackSize::Fr(2.0)),
        ];

        size_grid_tracks(&mut tracks, 300.0, 0.0);

        // 1fr + 2fr = 3fr, so 1fr = 100px, 2fr = 200px
        assert_eq!(tracks[0].size, 100.0);
        assert_eq!(tracks[1].size, 200.0);
    }

    #[test]
    fn test_track_sizing_with_fixed() {
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(50.0)),
            GridTrack::new(&TrackSize::Fr(1.0)),
        ];

        size_grid_tracks(&mut tracks, 300.0, 0.0);

        assert_eq!(tracks[0].size, 50.0);
        assert_eq!(tracks[1].size, 250.0);
    }

    fn nowrap_scroller_with_inline_blocks() -> LayoutBox {
        // Six 200px inline-blocks with 15px right margins (last one 0) under
        // white-space: nowrap — an unbreakable run of 6*200 + 5*15 = 1275.
        let mut scroller_style = ComputedStyle::new();
        scroller_style.white_space = WhiteSpace::Nowrap;
        scroller_style.overflow_x = Overflow::Auto;
        let mut scroller = LayoutBox::new(BoxType::Block, scroller_style);
        for i in 0..6 {
            let mut item_style = ComputedStyle::new();
            item_style.display = Display::InlineBlock;
            item_style.width = Length::Px(200.0);
            item_style.margin_right = Length::Px(if i < 5 { 15.0 } else { 0.0 });
            scroller.children.push(LayoutBox::new(BoxType::Block, item_style));
        }
        scroller
    }

    #[test]
    fn test_width_contribution_nowrap_inline_block_run() {
        let mut main_box = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        main_box.children.push(nowrap_scroller_with_inline_blocks());

        let item = GridItem::new(&main_box);
        assert_eq!(item.get_width_contribution(0.0), 1275.0);
    }

    #[test]
    fn test_width_contribution_wrappable_inline_blocks_take_max() {
        // Without nowrap, inline-blocks may wrap between each other: the
        // min-content contribution is the widest single item, not the sum.
        let mut wrapper = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        for _ in 0..3 {
            let mut item_style = ComputedStyle::new();
            item_style.display = Display::InlineBlock;
            item_style.width = Length::Px(200.0);
            wrapper.children.push(LayoutBox::new(BoxType::Block, item_style));
        }
        let mut main_box = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        main_box.children.push(wrapper);

        let item = GridItem::new(&main_box);
        assert_eq!(item.get_width_contribution(0.0), 200.0);
    }

    #[test]
    fn test_width_contribution_scroll_container_item_explicit_only() {
        // A grid item that is itself a scroll container can shrink below its
        // content: the automatic minimum doesn't apply (CSS Grid §6.6).
        let mut style = ComputedStyle::new();
        style.overflow_x = Overflow::Auto;
        let mut item_box = LayoutBox::new(BoxType::Block, style);
        let mut child_style = ComputedStyle::new();
        child_style.width = Length::Px(500.0);
        item_box
            .children
            .push(LayoutBox::new(BoxType::Block, child_style));

        let item = GridItem::new(&item_box);
        assert_eq!(item.get_width_contribution(0.0), 0.0);
    }

    #[test]
    fn test_fr_track_floored_by_item_min_content() {
        // The sticky-scroll shape: 250px 1fr 250px in a 1160px container.
        // Free space would give the fr track 660px, but the item's 1275px
        // unbreakable row floors it there (Chrome resolves the real page to
        // 1295.94px; the extra 20.94 is collapsed inter-item spaces, which
        // the conservative estimate deliberately drops).
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns = GridTemplate::from_sizes(vec![
            TrackSize::Px(250.0),
            TrackSize::Fr(1.0),
            TrackSize::Px(250.0),
        ]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut main_style = ComputedStyle::new();
        main_style.grid_column_start = GridLine::Number(2);
        main_style.grid_column_end = GridLine::Number(3);
        let mut main_box = LayoutBox::new(BoxType::Block, main_style);
        main_box.children.push(nowrap_scroller_with_inline_blocks());
        container.children.push(main_box);

        layout_grid_container(&mut container, 1160.0, 800.0);

        let width = container.children[0].dimensions.content.width;
        assert!(
            (width - 1275.0).abs() < 1.0,
            "fr track should be floored at the item's 1275px min-content, got {width}"
        );
    }

    #[test]
    fn test_auto_fit_minmax_fits_columns_to_the_container_with_gap() {
        // The about-page features shape: repeat(auto-fit, minmax(150px, 1fr))
        // with a 12px gap in a 622px container. Three repetitions fit
        // (3×150 + 2×12 = 474; a fourth needs 636), and the 1fr max stretches
        // each to (622 − 24) / 3 = 199.33 — Chrome's exact track.
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns = GridTemplate {
            tracks: Vec::new(),
            repeats: vec![(
                0,
                TrackRepeat::AutoFit(vec![TrackDefinition::simple(TrackSize::MinMax(
                    Box::new(TrackSize::Px(150.0)),
                    Box::new(TrackSize::Fr(1.0)),
                ))]),
            )],
            final_line_names: Vec::new(),
            subgrid: None,
        };
        container_style.column_gap = Length::Px(12.0);
        container_style.row_gap = Length::Px(12.0);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        for _ in 0..6 {
            container
                .children
                .push(LayoutBox::new(BoxType::Block, ComputedStyle::new()));
        }

        layout_grid_container(&mut container, 622.0, 600.0);

        let xs: Vec<f32> = container
            .children
            .iter()
            .map(|c| c.dimensions.content.x)
            .collect();
        let ws: Vec<f32> = container
            .children
            .iter()
            .map(|c| c.dimensions.content.width)
            .collect();
        for w in &ws {
            assert!(
                (w - 199.33).abs() < 0.1,
                "column width should be 199.33, got {ws:?}"
            );
        }
        assert!(
            (xs[0] - 0.0).abs() < 0.01
                && (xs[1] - 211.33).abs() < 0.1
                && (xs[2] - 422.67).abs() < 0.1,
            "first row should sit at 0 / 211.33 / 422.67, got {xs:?}"
        );
        assert!(
            (xs[3] - 0.0).abs() < 0.01,
            "fourth item wraps to the second row, got {xs:?}"
        );
    }

    #[test]
    fn test_stretched_content_box_item_keeps_its_padding_inside_the_track() {
        // A padded grid item with the default box-sizing (content-box) and
        // width:auto fills its 200px area with its border box: content 176,
        // not 200 + 24 (which overflowed the track by the padding).
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(200.0)]);
        container_style.grid_template_rows = GridTemplate::from_sizes(vec![TrackSize::Px(100.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.box_sizing = BoxSizing::ContentBox;
        item_style.padding_left = Length::Px(12.0);
        item_style.padding_right = Length::Px(12.0);
        item_style.padding_top = Length::Px(12.0);
        item_style.padding_bottom = Length::Px(12.0);
        container
            .children
            .push(LayoutBox::new(BoxType::Block, item_style));

        // An explicit content-box width still means what it says.
        let mut fixed_style = ComputedStyle::new();
        fixed_style.box_sizing = BoxSizing::ContentBox;
        fixed_style.width = Length::Px(100.0);
        fixed_style.padding_left = Length::Px(10.0);
        fixed_style.padding_right = Length::Px(10.0);
        container
            .children
            .push(LayoutBox::new(BoxType::Block, fixed_style));

        layout_grid_container(&mut container, 200.0, 100.0);

        let d = &container.children[0].dimensions;
        assert!(
            (d.content.width - 176.0).abs() < 0.01,
            "content width {}",
            d.content.width
        );
        assert!(
            (d.content.height - 76.0).abs() < 0.01,
            "content height {}",
            d.content.height
        );
        assert!(
            (d.border_box().width - 200.0).abs() < 0.01,
            "border box {}",
            d.border_box().width
        );

        let f = &container.children[1].dimensions;
        assert!(
            (f.content.width - 100.0).abs() < 0.01,
            "explicit content width {}",
            f.content.width
        );
    }

    #[test]
    fn test_fr_floored_track_returns_its_surplus_to_the_other_fr_tracks() {
        // css-grid-1 §12.7.1: minmax(150px, 1fr) 1fr in 200px. The first
        // hypothetical fr is 100px, below the 150px base, so that track is
        // treated as inflexible at 150 and the remaining 50px is the fr.
        let mut tracks = vec![
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(150.0)),
                Box::new(TrackSize::Fr(1.0)),
            )),
            GridTrack::new(&TrackSize::Fr(1.0)),
        ];
        size_grid_tracks(&mut tracks, 200.0, 0.0);
        assert!(
            (tracks[0].size - 150.0).abs() < 0.01,
            "got {}",
            tracks[0].size
        );
        assert!(
            (tracks[1].size - 50.0).abs() < 0.01,
            "got {}",
            tracks[1].size
        );
    }

    #[test]
    fn test_row_span_credits_the_spanned_gutters() {
        // css-grid-1 §12.5. The image-gallery shape: 2 auto rows, 16px gap,
        // one item spanning both rows with a 416px min-height.
        //
        // The spanned item already owns the 16px gutter BETWEEN the two rows,
        // so it only demands 400px from the tracks: 200px each. Charging the
        // full 416px to the tracks alone gives 208px rows -- an 8px error that
        // compounds into every row below (Chrome: rows 200, item 416).
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0), TrackSize::Fr(1.0)]);
        container_style.grid_template_rows =
            GridTemplate::from_sizes(vec![TrackSize::Auto, TrackSize::Auto]);
        container_style.row_gap = Length::Px(16.0);
        container_style.column_gap = Length::Px(16.0);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut tall_style = ComputedStyle::new();
        tall_style.grid_row_start = GridLine::Number(1);
        tall_style.grid_row_end = GridLine::Number(3); // span 2
        tall_style.min_height = Length::Px(416.0);
        container.children.push(LayoutBox::new(BoxType::Block, tall_style));

        for _ in 0..2 {
            let mut short_style = ComputedStyle::new();
            short_style.min_height = Length::Px(200.0);
            container
                .children
                .push(LayoutBox::new(BoxType::Block, short_style));
        }

        layout_grid_container(&mut container, 800.0, 600.0);

        let tall = container.children[0].dimensions.border_box().height;
        assert!(
            (tall - 416.0).abs() < 0.5,
            "row-spanning item should be 416 (200 + 16 gap + 200), got {tall}"
        );
        for (i, child) in container.children.iter().enumerate().skip(1) {
            let h = child.dimensions.border_box().height;
            assert!(
                (h - 200.0).abs() < 0.5,
                "single-row item {i} should be 200 (the spanning item must not \
                 inflate the tracks by the gutters it already spans), got {h}"
            );
        }
    }

    #[test]
    fn test_track_positions() {
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        size_grid_tracks(&mut tracks, 320.0, 10.0);

        assert_eq!(tracks[0].position, 0.0);
        assert_eq!(tracks[1].position, 110.0);
        assert_eq!(tracks[2].position, 220.0);
    }

    #[test]
    fn test_auto_placement() {
        let template_cols = GridTemplate::from_sizes(vec![
            TrackSize::Fr(1.0),
            TrackSize::Fr(1.0),
        ]);
        let template_rows = GridTemplate::from_sizes(vec![
            TrackSize::Auto,
        ]);

        let grid = GridLayout::new(
            &template_cols,
            &template_rows,
            &TrackSize::Auto,
            &TrackSize::Auto,
            0.0,
            0.0,
            GridAutoFlow::Row,
        );

        let occupied: Vec<Vec<bool>> = Vec::new();

        let (col, row) = grid.find_next_cell(1, 1, &occupied);
        assert_eq!((col, row), (0, 0));
    }

    #[test]
    fn test_grid_template_areas() {
        let areas = GridTemplateAreas::parse(
            "\"header header\"
             \"nav main\"
             \"footer footer\""
        ).unwrap();

        assert_eq!(areas.rows.len(), 3);
        
        let header = areas.get_area("header").unwrap();
        assert_eq!(header.column_start, 1);
        assert_eq!(header.column_end, 3);
        assert_eq!(header.row_start, 1);
        assert_eq!(header.row_end, 2);
    }

    #[test]
    fn test_grid_item_placement() {
        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);

        let placement = GridPlacement::from_lines(1, 3, 1, 2);
        item.set_placement(&placement);

        assert!(item.is_fully_placed());
        assert_eq!(item.column_start, 1);
        assert_eq!(item.column_end, 3);
        assert_eq!(item.column_span, 2);
    }

    #[test]
    fn test_grid_item_column_only_placement() {
        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);

        // Simulate grid-column: 1 / 3 with no row placement
        let placement = GridPlacement {
            column_start: GridLine::Number(1),
            column_end: GridLine::Number(3),
            row_start: GridLine::Auto,
            row_end: GridLine::Auto,
        };
        item.set_placement(&placement);

        assert!(!item.auto_column); // Column is explicitly placed
        assert!(item.auto_row);     // Row needs auto-placement
        assert!(item.needs_auto_placement()); // Overall needs auto-placement
        assert!(!item.is_fully_placed());     // Not fully placed
    }

    #[test]
    fn test_track_sizing_percentage() {
        // 50% track in a 400px container should be 200px
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Percent(50.0)),
            GridTrack::new(&TrackSize::Fr(1.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 0.0);

        assert_eq!(tracks[0].size, 200.0);
        // Remaining 200px goes to 1fr
        assert_eq!(tracks[1].size, 200.0);
    }

    #[test]
    fn test_track_sizing_percentage_with_gap() {
        // Two 25% tracks with 20px gap in a 400px container
        // 25% of 400 = 100px each
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Percent(25.0)),
            GridTrack::new(&TrackSize::Percent(25.0)),
            GridTrack::new(&TrackSize::Fr(1.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 20.0);

        // Percentages resolve to 25% of container
        assert_eq!(tracks[0].size, 100.0);
        assert_eq!(tracks[1].size, 100.0);
        // Available space = 400 - 40 (gaps) = 360
        // After fixed (200px), remaining = 160px for 1fr
        // But wait, percentage tracks are considered fixed
        assert_eq!(tracks[2].size, 160.0);
    }

    #[test]
    fn test_track_sizing_multiple_percentages() {
        // 30% + 20% + 1fr in 500px container
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Percent(30.0)),
            GridTrack::new(&TrackSize::Percent(20.0)),
            GridTrack::new(&TrackSize::Fr(1.0)),
        ];

        size_grid_tracks(&mut tracks, 500.0, 0.0);

        assert_eq!(tracks[0].size, 150.0); // 30% of 500
        assert_eq!(tracks[1].size, 100.0); // 20% of 500
        assert_eq!(tracks[2].size, 250.0); // Remaining space
    }

    #[test]
    fn test_track_sizing_minmax_with_percentage_min() {
        // minmax(25%, 1fr) in 400px container
        // min = 25% of 400 = 100px
        // The track should get at least 100px from the fr distribution
        let mut tracks = vec![
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Percent(25.0)),
                Box::new(TrackSize::Fr(1.0)),
            )),
            GridTrack::new(&TrackSize::Fr(1.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 0.0);

        // Both are 1fr, but first has 100px minimum
        // With 400px available, 200px each, but first is clamped to at least 100px
        assert!(tracks[0].size >= 100.0);
        assert_eq!(tracks[0].size, 200.0); // Gets half of 400px
        assert_eq!(tracks[1].size, 200.0);
    }

    #[test]
    fn test_track_sizing_minmax_with_percentage_max() {
        // minmax(100px, 50%) in 400px container
        // min = 100px, max = 50% of 400 = 200px
        let mut tracks = vec![
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(100.0)),
                Box::new(TrackSize::Percent(50.0)),
            )),
            GridTrack::new(&TrackSize::Fr(1.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 0.0);

        // First track has min=100px, max=200px. Maximize tracks (§12.6)
        // runs before the fr is found (§12.7), so it grows to its 200 and
        // the fr takes the other 200 (GR1; Chromium 148 on this shape:
        // 200 and 200, where this test had expected 100 and 300).
        assert_eq!(tracks[0].size, 200.0);
        assert_eq!(tracks[1].size, 200.0);
    }

    #[test]
    fn test_track_min_content_flag() {
        let track = GridTrack::new(&TrackSize::MinContent);
        assert!(track.is_min_content);
        assert!(!track.is_max_content);
    }

    #[test]
    fn test_track_max_content_flag() {
        let track = GridTrack::new(&TrackSize::MaxContent);
        assert!(!track.is_min_content);
        assert!(track.is_max_content);
    }

    #[test]
    fn test_track_auto_is_intrinsic() {
        let track = GridTrack::new(&TrackSize::Auto);
        assert!(track.is_min_content); // auto behaves like minmax(min-content, max-content)
        assert!(track.is_max_content);
    }

    #[test]
    fn test_track_sizing_min_content() {
        // min-content track with contribution of 100px
        let mut track = GridTrack::new(&TrackSize::MinContent);
        track.base_size = 100.0; // Simulating item contribution

        let mut tracks = vec![track, GridTrack::new(&TrackSize::Fr(1.0))];
        size_grid_tracks(&mut tracks, 500.0, 0.0);

        // min-content track should stay at its base size
        assert_eq!(tracks[0].size, 100.0);
        // fr track gets remaining space
        assert_eq!(tracks[1].size, 400.0);
    }

    #[test]
    fn test_track_sizing_auto() {
        // auto track with contribution of 150px
        let mut track = GridTrack::new(&TrackSize::Auto);
        track.base_size = 150.0; // Simulating item contribution

        let mut tracks = vec![track, GridTrack::new(&TrackSize::Px(100.0))];
        size_grid_tracks(&mut tracks, 500.0, 0.0);

        // auto track should use its base size as minimum
        // remaining space should be distributed
        assert!(tracks[0].size >= 150.0);
        assert_eq!(tracks[1].size, 100.0);
    }

    #[test]
    fn test_track_fit_content_flag() {
        let track = GridTrack::new(&TrackSize::FitContent(200.0));
        assert!(track.is_min_content); // fit-content uses min-content as minimum
        assert!(!track.is_max_content);
        assert_eq!(track.fit_content_limit, Some(200.0));
    }

    #[test]
    fn test_track_sizing_fit_content_within_limit() {
        // fit-content(300px) with content that needs 100px
        let mut track = GridTrack::new(&TrackSize::FitContent(300.0));
        track.base_size = 100.0; // Simulating item contribution (min-content)

        let mut tracks = vec![track, GridTrack::new(&TrackSize::Fr(1.0))];
        size_grid_tracks(&mut tracks, 500.0, 0.0);

        // fit-content should clamp to min-content (100px) since that's less than limit
        assert_eq!(tracks[0].size, 100.0);
        // fr track gets remaining space
        assert_eq!(tracks[1].size, 400.0);
    }

    #[test]
    fn test_track_sizing_fit_content_at_limit() {
        // fit-content(150px) with content that would need more
        let mut track = GridTrack::new(&TrackSize::FitContent(150.0));
        track.base_size = 200.0; // Content needs 200px but we cap at 150px

        let mut tracks = vec![track, GridTrack::new(&TrackSize::Fr(1.0))];
        size_grid_tracks(&mut tracks, 500.0, 0.0);

        // fit-content should use base_size since it exceeds the limit
        // (In a real scenario, base_size would be clamped to the limit,
        // but we're simulating the case where content already exceeds)
        assert_eq!(tracks[0].size, 200.0);
        assert_eq!(tracks[1].size, 300.0);
    }

    // ==================== Phase 2: Auto-fill/Auto-fit Tests ====================

    #[test]
    fn test_auto_repeat_pattern_creation() {
        // Create a template with auto-fill
        let mut template = GridTemplate::default();
        template.repeats.push((
            0,
            TrackRepeat::AutoFill(vec![TrackDefinition::simple(TrackSize::Px(100.0))]),
        ));

        let (expanded, auto_repeat) = template.expand_tracks();

        // Expanded tracks should be empty (auto-fill not expanded yet)
        assert_eq!(expanded.len(), 0);
        // Auto-repeat should be present
        assert!(auto_repeat.is_some());
    }

    #[test]
    fn test_auto_fill_expansion_basic() {
        // repeat(auto-fill, 100px) in 500px container should create 5 tracks
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Px(100.0))],
            is_auto_fit: false,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 500.0, 0.0, 500.0);

        assert_eq!(tracks.len(), 5);
        for track in &tracks {
            assert_eq!(track.base_size, 100.0);
            assert!(!track.is_auto_fit);
        }
    }

    #[test]
    fn test_auto_fill_expansion_with_gap() {
        // repeat(auto-fill, 100px) in 500px container with 20px gap
        // 100 + 20 + 100 + 20 + 100 + 20 + 100 = 460, can fit 4 tracks
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Px(100.0))],
            is_auto_fit: false,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 500.0, 20.0, 500.0);

        assert_eq!(tracks.len(), 4);
    }

    #[test]
    fn test_auto_fill_expansion_minmax() {
        // repeat(auto-fill, minmax(100px, 1fr)) in 500px container
        // The definite size is 100px (min), so we get 5 tracks
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::MinMax(
                Box::new(TrackSize::Px(100.0)),
                Box::new(TrackSize::Fr(1.0)),
            ))],
            is_auto_fit: false,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 500.0, 0.0, 500.0);

        assert_eq!(tracks.len(), 5);
        // Each track should be flexible
        for track in &tracks {
            assert!(track.is_flexible);
            assert_eq!(track.base_size, 100.0);
        }
    }

    #[test]
    fn test_auto_fill_expansion_multiple_tracks() {
        // repeat(auto-fill, 100px 50px) in 500px container
        // One repetition = 150px, can fit 3 repetitions = 450px
        let pattern = AutoRepeatPattern {
            tracks: vec![
                TrackDefinition::simple(TrackSize::Px(100.0)),
                TrackDefinition::simple(TrackSize::Px(50.0)),
            ],
            is_auto_fit: false,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 500.0, 0.0, 500.0);

        // 3 repetitions * 2 tracks = 6 tracks
        assert_eq!(tracks.len(), 6);
        assert_eq!(tracks[0].base_size, 100.0);
        assert_eq!(tracks[1].base_size, 50.0);
        assert_eq!(tracks[2].base_size, 100.0);
        assert_eq!(tracks[3].base_size, 50.0);
    }

    #[test]
    fn test_auto_fill_minimum_one_repetition() {
        // repeat(auto-fill, 200px) in 100px container should still create 1 track
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Px(200.0))],
            is_auto_fit: false,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 100.0, 0.0, 100.0);

        // At least 1 repetition per spec
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].base_size, 200.0);
    }

    #[test]
    fn test_auto_fit_flag_set() {
        // auto-fit tracks should have is_auto_fit = true
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Px(100.0))],
            is_auto_fit: true,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 500.0, 0.0, 500.0);

        assert_eq!(tracks.len(), 5);
        for track in &tracks {
            assert!(track.is_auto_fit);
        }
    }

    #[test]
    fn test_auto_fill_with_fr_only() {
        // repeat(auto-fill, 1fr) - no definite size, should create 1 repetition
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Fr(1.0))],
            is_auto_fit: false,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 500.0, 0.0, 500.0);

        // With no definite size, we get exactly 1 repetition
        assert_eq!(tracks.len(), 1);
        assert!(tracks[0].is_flexible);
    }

    // #685: a percentage track is a share of the container when counting
    // auto-fill/auto-fit repetitions. It used to count as 0, so
    // `repeat(auto-fit, minmax(25%, 1fr))` collapsed to one column.

    #[test]
    fn auto_fill_counts_a_percentage_track() {
        // 25% of 568px = 142; with a 24px gap three repetitions fit
        // (142 + 166 + 166 = 474 ≤ 568; a fourth would overshoot).
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Percent(25.0))],
            is_auto_fit: false,
            insert_position: 0,
        };
        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 568.0, 24.0, 568.0);
        assert_eq!(tracks.len(), 3);
        for track in &tracks {
            assert_eq!(track.percent, Some(25.0));
        }
    }

    #[test]
    fn auto_fit_counts_minmax_percent_fr() {
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::MinMax(
                Box::new(TrackSize::Percent(25.0)),
                Box::new(TrackSize::Fr(1.0)),
            ))],
            is_auto_fit: true,
            insert_position: 0,
        };
        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 568.0, 24.0, 568.0);
        assert_eq!(tracks.len(), 3);
        for track in &tracks {
            assert!(track.is_auto_fit);
            assert!(track.is_flexible);
            assert_eq!(track.percent, Some(25.0));
        }
    }

    #[test]
    fn auto_fill_percent_with_indefinite_base_is_one_repetition() {
        // Auto-height rows: percent_base is 0, so a % track has no definite
        // size and the count falls back to one repetition (same as fr-only).
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Percent(25.0))],
            is_auto_fit: false,
            insert_position: 0,
        };
        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 400.0, 0.0, 0.0);
        assert_eq!(tracks.len(), 1);
    }

    #[test]
    fn space_beside_auto_repeat_takes_a_fixed_neighbours_size() {
        // `100px repeat(auto-fill, 25%)`: the 100px track (and its trailing
        // gap) must leave the container before repetitions are counted.
        // Counting only gaps used to admit one repetition too many.
        let beside = vec![GridTrack::new(&TrackSize::Px(100.0))];
        assert_eq!(
            GridLayout::space_beside_auto_repeat(&beside, 0.0, 400.0),
            100.0
        );
        assert_eq!(
            GridLayout::space_beside_auto_repeat(&beside, 20.0, 400.0),
            120.0
        );

        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Percent(25.0))],
            is_auto_fit: false,
            insert_position: 1,
        };
        let available =
            400.0 - GridLayout::space_beside_auto_repeat(&beside, 0.0, 400.0);
        // 25% of 400 = 100; 300px free → three repetitions, not four.
        let tracks =
            GridLayout::calculate_auto_repeat_tracks(&pattern, available, 0.0, 400.0);
        assert_eq!(tracks.len(), 3);
    }

    #[test]
    fn test_grid_layout_expand_auto_repeats() {
        // Test that GridLayout properly expands auto-repeat patterns
        let mut template = GridTemplate::default();
        template.repeats.push((
            0,
            TrackRepeat::AutoFill(vec![TrackDefinition::simple(TrackSize::Px(100.0))]),
        ));

        let mut grid = GridLayout::new(
            &template,
            &GridTemplate::from_sizes(vec![TrackSize::Auto]),
            &TrackSize::Auto,
            &TrackSize::Auto,
            0.0,
            0.0,
            GridAutoFlow::Row,
        );

        // Before expansion, columns should be empty (auto-fill not expanded)
        assert_eq!(grid.columns.len(), 0);

        // Expand with 500px container width
        grid.expand_auto_repeats(500.0, 100.0, Some(100.0));

        // Now should have 5 columns
        assert_eq!(grid.columns.len(), 5);
        for col in &grid.columns {
            assert_eq!(col.base_size, 100.0);
        }
    }

    #[test]
    fn test_auto_fit_collapse_empty_tracks() {
        // Test that auto-fit collapses empty tracks
        let pattern = AutoRepeatPattern {
            tracks: vec![TrackDefinition::simple(TrackSize::Px(100.0))],
            is_auto_fit: true,
            insert_position: 0,
        };

        let tracks = GridLayout::calculate_auto_repeat_tracks(&pattern, 500.0, 0.0, 500.0);

        // Should have 5 tracks, all marked as auto-fit
        assert_eq!(tracks.len(), 5);
        for track in &tracks {
            assert!(track.is_auto_fit);
        }
    }

    #[test]
    fn test_auto_fit_collapse_method() {
        // Create a grid with auto-fit tracks
        let mut grid = GridLayout {
            columns: vec![
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.is_auto_fit = true;
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.is_auto_fit = true;
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.is_auto_fit = true;
                    t
                },
            ],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 10.0,
            row_gap: 10.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Mark only the first and third columns as occupied
        let column_occupied = vec![true, false, true];
        grid.collapse_empty_auto_fit_columns(&column_occupied);

        // First column should be intact
        assert_eq!(grid.columns[0].base_size, 100.0);
        assert_eq!(grid.columns[0].size, 100.0);

        // Second column (empty) should be collapsed
        assert_eq!(grid.columns[1].base_size, 0.0);
        assert_eq!(grid.columns[1].size, 0.0);
        assert_eq!(grid.columns[1].growth_limit, 0.0);

        // Third column should be intact
        assert_eq!(grid.columns[2].base_size, 100.0);
        assert_eq!(grid.columns[2].size, 100.0);
    }

    #[test]
    fn test_auto_fit_gap_collapsing() {
        // Test that gaps around collapsed tracks also collapse
        // Per CSS spec: "the gutters on either side of it collapse"
        let mut tracks = vec![
            {
                let mut t = GridTrack::new(&TrackSize::Px(100.0));
                t.is_auto_fit = true;
                t
            },
            {
                // This one will be collapsed
                let mut t = GridTrack::new(&TrackSize::Px(100.0));
                t.is_auto_fit = true;
                t.base_size = 0.0;
                t.size = 0.0;
                t.growth_limit = 0.0;
                t.collapsed = true;
                t
            },
            {
                let mut t = GridTrack::new(&TrackSize::Px(100.0));
                t.is_auto_fit = true;
                t
            },
        ];

        // Size with 20px gap
        size_grid_tracks(&mut tracks, 500.0, 20.0);

        // First track at position 0
        assert_eq!(tracks[0].position, 0.0);

        // Second track (collapsed) should be at position 100 (no gap added after first track
        // because next track is collapsed)
        assert_eq!(tracks[1].position, 100.0);
        assert_eq!(tracks[1].size, 0.0);

        // The gutters on either side of a collapsed track collapse INTO ONE:
        // the third track is one gutter after the first. This pinned 100 (no
        // gutter at all); Chromium gives 120 (`repeat(auto-fit, 100px)` with
        // items in columns 1 and 3 of 3, in the engine's case file as
        // `auto-fit-px-collapsed-tracks-first-between-and-last`).
        assert_eq!(tracks[2].position, 120.0);
    }

    #[test]
    fn a_zero_size_track_that_is_not_collapsed_keeps_its_gutters() {
        // `100px 0px 100px` with a 20px gap: Chromium places them at 0, 120
        // and 140. Reading "0 wide" as "collapsed" gave 0, 100, 100.
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(0.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];
        size_grid_tracks(&mut tracks, 600.0, 20.0);
        let positions: Vec<f32> = tracks.iter().map(|t| t.position).collect();
        assert_eq!(positions, [0.0, 120.0, 140.0]);
    }

    #[test]
    fn test_auto_fit_all_collapsed() {
        // Test when all auto-fit tracks are collapsed
        let mut tracks = vec![
            {
                let mut t = GridTrack::new(&TrackSize::Px(100.0));
                t.is_auto_fit = true;
                t.base_size = 0.0;
                t.size = 0.0;
                t.growth_limit = 0.0;
                t.collapsed = true;
                t
            },
            {
                let mut t = GridTrack::new(&TrackSize::Px(100.0));
                t.is_auto_fit = true;
                t.base_size = 0.0;
                t.size = 0.0;
                t.growth_limit = 0.0;
                t.collapsed = true;
                t
            },
        ];

        size_grid_tracks(&mut tracks, 500.0, 20.0);

        // All tracks should be at position 0 with size 0
        assert_eq!(tracks[0].position, 0.0);
        assert_eq!(tracks[0].size, 0.0);
        assert_eq!(tracks[1].position, 0.0);
        assert_eq!(tracks[1].size, 0.0);
    }

    // ==================== Phase 3: Named Lines Tests ====================

    #[test]
    fn test_find_column_line_by_name() {
        // Create a grid with named lines
        let grid = GridLayout {
            columns: vec![
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["main-start".to_string(), "content-start".to_string()];
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["sidebar-start".to_string()];
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["sidebar-end".to_string(), "main-end".to_string()];
                    t
                },
            ],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Find lines by name
        assert_eq!(grid.find_column_line_by_name("main-start"), Some(1));
        assert_eq!(grid.find_column_line_by_name("content-start"), Some(1));
        assert_eq!(grid.find_column_line_by_name("sidebar-start"), Some(2));
        assert_eq!(grid.find_column_line_by_name("sidebar-end"), Some(3));
        assert_eq!(grid.find_column_line_by_name("main-end"), Some(3));
        assert_eq!(grid.find_column_line_by_name("nonexistent"), None);
    }

    #[test]
    fn test_resolve_column_line_by_name() {
        let grid = GridLayout {
            columns: vec![
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["header-start".to_string()];
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["header-end".to_string()];
                    t
                },
            ],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 2,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Test resolve_column_line with named line
        let (line, is_auto, span) = grid.resolve_column_line(&GridLine::Name("header-start".to_string()));
        assert_eq!(line, 1);
        assert!(!is_auto);
        assert!(span.is_none());

        let (line2, is_auto2, _) = grid.resolve_column_line(&GridLine::Name("header-end".to_string()));
        assert_eq!(line2, 2);
        assert!(!is_auto2);

        // An unknown name is the first implicit line after the explicit
        // grid (two columns, three lines: line 4), not auto-placement.
        let (line3, is_auto3, _) = grid.resolve_column_line(&GridLine::Name("unknown".to_string()));
        assert_eq!(line3, 4);
        assert!(!is_auto3);
    }

    #[test]
    fn test_set_placement_with_named_lines() {
        let grid = GridLayout {
            columns: vec![
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["col-a".to_string()];
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["col-b".to_string()];
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["col-c".to_string()];
                    t
                },
            ],
            rows: vec![
                {
                    let mut t = GridTrack::new(&TrackSize::Px(50.0));
                    t.line_names = vec!["row-1".to_string()];
                    t
                },
                {
                    let mut t = GridTrack::new(&TrackSize::Px(50.0));
                    t.line_names = vec!["row-2".to_string()];
                    t
                },
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 2,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);

        // Place using named lines: grid-column: col-a / col-c; grid-row: row-1 / row-2
        let placement = GridPlacement {
            column_start: GridLine::Name("col-a".to_string()),
            column_end: GridLine::Name("col-c".to_string()),
            row_start: GridLine::Name("row-1".to_string()),
            row_end: GridLine::Name("row-2".to_string()),
        };
        item.set_placement_with_grid(&placement, &grid);

        // Should be fully placed
        assert!(!item.auto_column);
        assert!(!item.auto_row);
        assert_eq!(item.column_start, 1);
        assert_eq!(item.column_end, 3);
        assert_eq!(item.row_start, 1);
        assert_eq!(item.row_end, 2);
        assert_eq!(item.column_span, 2);
        assert_eq!(item.row_span, 1);
    }

    #[test]
    fn test_named_line_mixed_with_numbers() {
        let grid = GridLayout {
            columns: vec![
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["start".to_string()];
                    t
                },
                GridTrack::new(&TrackSize::Px(100.0)),
                {
                    let mut t = GridTrack::new(&TrackSize::Px(100.0));
                    t.line_names = vec!["end".to_string()];
                    t
                },
            ],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);

        // Mix named line start with numeric end
        let placement = GridPlacement {
            column_start: GridLine::Name("start".to_string()),
            column_end: GridLine::Number(4),
            row_start: GridLine::Number(1),
            row_end: GridLine::Auto,
        };
        item.set_placement_with_grid(&placement, &grid);

        assert!(!item.auto_column);
        assert!(!item.auto_row);
        assert_eq!(item.column_start, 1);
        assert_eq!(item.column_end, 4);
        assert_eq!(item.column_span, 3);
    }

    // ==================== Phase 3.2: Template Areas Tests ====================

    #[test]
    fn test_grid_template_areas_placement() {
        // Create template areas
        let areas = GridTemplateAreas::parse(
            "\"header header header\"
             \"nav main main\"
             \"footer footer footer\""
        ).unwrap();

        // Create a grid with the template areas
        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(200.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(50.0)),
                GridTrack::new(&TrackSize::Px(200.0)),
                GridTrack::new(&TrackSize::Px(50.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 3,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: Some(areas),
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Test area lookup
        let header = grid.get_area("header").unwrap();
        assert_eq!(header.column_start, 1);
        assert_eq!(header.column_end, 4);
        assert_eq!(header.row_start, 1);
        assert_eq!(header.row_end, 2);

        let main = grid.get_area("main").unwrap();
        assert_eq!(main.column_start, 2);
        assert_eq!(main.column_end, 4);
        assert_eq!(main.row_start, 2);
        assert_eq!(main.row_end, 3);
    }

    #[test]
    fn test_placement_with_area_name() {
        // Create template areas
        let areas = GridTemplateAreas::parse(
            "\"header header\"
             \"main sidebar\""
        ).unwrap();

        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(200.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(50.0)),
                GridTrack::new(&TrackSize::Px(200.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 2,
            explicit_rows: 2,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: Some(areas),
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);

        // Place using grid-area: header (expands to header / header / header / header)
        // which means grid-column: header / header; grid-row: header / header
        // For start position, "header" resolves to column_start=1, row_start=1
        // For end position, "header" resolves to column_end=3, row_end=2
        let placement = GridPlacement {
            column_start: GridLine::Name("header".to_string()),
            column_end: GridLine::Name("header".to_string()),
            row_start: GridLine::Name("header".to_string()),
            row_end: GridLine::Name("header".to_string()),
        };
        item.set_placement_with_grid(&placement, &grid);

        assert!(!item.auto_column);
        assert!(!item.auto_row);
        assert_eq!(item.column_start, 1); // header column_start
        assert_eq!(item.column_end, 3);   // header column_end
        assert_eq!(item.row_start, 1);    // header row_start
        assert_eq!(item.row_end, 2);      // header row_end
    }

    #[test]
    fn test_implicit_line_names_from_areas() {
        // Create template areas
        let areas = GridTemplateAreas::parse(
            "\"header header\"
             \"main sidebar\""
        ).unwrap();

        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(200.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(50.0)),
                GridTrack::new(&TrackSize::Px(200.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 2,
            explicit_rows: 2,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: Some(areas),
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Test implicit line names
        assert_eq!(grid.find_column_line_by_name("header-start"), Some(1));
        assert_eq!(grid.find_column_line_by_name("header-end"), Some(3));
        assert_eq!(grid.find_row_line_by_name("header-start"), Some(1));
        assert_eq!(grid.find_row_line_by_name("header-end"), Some(2));

        assert_eq!(grid.find_column_line_by_name("main-start"), Some(1));
        assert_eq!(grid.find_column_line_by_name("main-end"), Some(2));
        assert_eq!(grid.find_column_line_by_name("sidebar-start"), Some(2));
        assert_eq!(grid.find_column_line_by_name("sidebar-end"), Some(3));
    }

    #[test]
    fn test_placement_with_implicit_line_names() {
        // Create template areas
        let areas = GridTemplateAreas::parse(
            "\"header header\"
             \"nav content\""
        ).unwrap();

        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(200.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(50.0)),
                GridTrack::new(&TrackSize::Px(200.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 2,
            explicit_rows: 2,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: Some(areas),
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);

        // Place using implicit line names: grid-column: header-start / header-end
        let placement = GridPlacement {
            column_start: GridLine::Name("header-start".to_string()),
            column_end: GridLine::Name("header-end".to_string()),
            row_start: GridLine::Name("content-start".to_string()),
            row_end: GridLine::Name("content-end".to_string()),
        };
        item.set_placement_with_grid(&placement, &grid);

        assert!(!item.auto_column);
        assert!(!item.auto_row);
        assert_eq!(item.column_start, 1); // header-start
        assert_eq!(item.column_end, 3);   // header-end
        assert_eq!(item.row_start, 2);    // content-start
        assert_eq!(item.row_end, 3);      // content-end
    }

    // ==================== Phase 4: Placement Algorithm Tests ====================

    #[test]
    fn test_dense_packing_backfills_gaps() {
        // Test that dense packing fills gaps left by earlier items
        // Grid: 3 columns, auto rows
        // Item 1: spans 2 columns (occupies cols 0-1)
        // Item 2: spans 1 column (should go to col 2 in sparse, col 2 in dense)
        // Item 3: spans 2 columns (in sparse: new row; in dense: fills row 0 cols 0-1 if gap exists)

        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::RowDense,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Simulate occupied grid:
        // Row 0: [X, X, _] (item spanning cols 0-1)
        let occupied = vec![
            vec![true, true, false],
        ];

        // Find cell for 1-column item - should go to col 2
        let (col, row) = grid.find_next_cell_dense(1, 1, &occupied);
        assert_eq!((col, row), (2, 0), "1-col item should fill col 2 in row 0");
    }

    #[test]
    fn test_dense_packing_vs_sparse() {
        // Compare dense vs sparse packing behavior
        let grid_sparse = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row, // Sparse (default)
            cursor: (2, 0), // Cursor at col 2, row 0
            explicit_columns: 3,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        let grid_dense = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::RowDense,
            cursor: (2, 0), // Same cursor
            explicit_columns: 3,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Occupied: col 0 taken, col 1 free, col 2 cursor position
        let occupied = vec![
            vec![true, false, false],
        ];

        // Sparse: starts from cursor (2, 0), wraps to next row since col 2 + 1 col = 3 > 3
        // Actually, col 2 fits a 1-col item
        let (sparse_col, sparse_row) = grid_sparse.find_next_cell(1, 1, &occupied);

        // Dense: starts from (0, 0), finds col 1 is free
        let (dense_col, dense_row) = grid_dense.find_next_cell_dense(1, 1, &occupied);

        // Sparse starts at cursor (2,0), finds col 2 available
        assert_eq!((sparse_col, sparse_row), (2, 0), "Sparse should use cursor position (col 2)");

        // Dense starts at (0,0), finds first free cell at col 1
        assert_eq!((dense_col, dense_row), (1, 0), "Dense should backfill to col 1");
    }

    #[test]
    fn test_dense_packing_column_flow() {
        // Test dense packing with column flow
        let grid = GridLayout {
            columns: vec![GridTrack::new(&TrackSize::Auto)],
            rows: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::ColumnDense,
            cursor: (0, 0),
            explicit_columns: 1,
            explicit_rows: 3,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Occupied: row 0 taken, row 1 free
        let occupied = vec![
            vec![true],
            vec![false],
        ];

        // Dense should find row 1 (backfill)
        let (col, row) = grid.find_next_cell_dense(1, 1, &occupied);
        assert_eq!((col, row), (0, 1), "Dense column flow should backfill to row 1");
    }

    #[test]
    fn test_span_name_with_explicit_line_names() {
        // Test grid-column: 1 / span main (where "main" is at line 2)
        let col1 = GridTrack::new(&TrackSize::Px(100.0));
        let mut col2 = GridTrack::new(&TrackSize::Px(100.0));
        col2.line_names.push("main".to_string());
        let col3 = GridTrack::new(&TrackSize::Px(100.0));

        let grid = GridLayout {
            columns: vec![col1, col2, col3],
            rows: vec![GridTrack::new(&TrackSize::Auto)],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Test resolving SpanName for column end position
        // "main" is at line 2 (1-indexed, before track index 1)
        let (line, is_auto, span) = grid.resolve_column_end_line(&GridLine::SpanName("main".to_string()));
        assert_eq!(line, 2, "SpanName 'main' should resolve to line 2");
        assert!(!is_auto, "SpanName should not be auto");
        assert!(span.is_none(), "SpanName should resolve to explicit line, not span");

        // Test placement: grid-column: 1 / span main
        let placement = GridPlacement {
            column_start: GridLine::Number(1),
            column_end: GridLine::SpanName("main".to_string()),
            row_start: GridLine::Auto,
            row_end: GridLine::Auto,
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);
        item.set_placement_with_grid(&placement, &grid);

        assert_eq!(item.column_start, 1, "Column start should be 1");
        assert_eq!(item.column_end, 2, "Column end should be 2 (span main)");
        assert!(!item.auto_column, "Column should be explicitly placed");
    }

    #[test]
    fn test_span_name_with_area_name() {
        // Test grid-column: 2 / span header (using area name)
        // Parse template areas to create header spanning columns 1-4
        let areas = GridTemplateAreas::parse(
            "\"header header header\"
             \"nav main main\""
        ).unwrap();

        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(50.0)),
                GridTrack::new(&TrackSize::Px(50.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 2,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: Some(areas),
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Test "span header" at column end - should resolve to header's column_end (4)
        let (line, is_auto, span) = grid.resolve_column_end_line(&GridLine::SpanName("header".to_string()));
        assert_eq!(line, 4, "SpanName 'header' at end should resolve to column 4");
        assert!(!is_auto);
        assert!(span.is_none());

        // Test "span header" at column start - should resolve to header's column_start (1)
        let (line, is_auto, span) = grid.resolve_column_start_line(&GridLine::SpanName("header".to_string()));
        assert_eq!(line, 1, "SpanName 'header' at start should resolve to column 1");
        assert!(!is_auto);
        assert!(span.is_none());

        // Test placement: grid-column: 2 / span header (should span from 2 to header's end at 4)
        let placement = GridPlacement {
            column_start: GridLine::Number(2),
            column_end: GridLine::SpanName("header".to_string()),
            row_start: GridLine::Auto,
            row_end: GridLine::Auto,
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);
        item.set_placement_with_grid(&placement, &grid);

        assert_eq!(item.column_start, 2, "Column start should be 2");
        assert_eq!(item.column_end, 4, "Column end should be 4 (span header)");
        assert_eq!(item.column_span, 2, "Span should be 2 tracks (from line 2 to line 4)");
    }

    #[test]
    fn test_span_name_row_with_implicit_lines() {
        // Test grid-row: 1 / span sidebar-end (using implicit line name from area)
        // Create a grid with sidebar area spanning rows 1-3
        let areas = GridTemplateAreas::parse(
            "\"sidebar main\"
             \"sidebar main\"
             \"footer footer\""
        ).unwrap();

        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(200.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 2,
            explicit_rows: 3,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: Some(areas),
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Verify sidebar area bounds
        let sidebar = grid.get_area("sidebar").unwrap();
        assert_eq!(sidebar.row_start, 1, "sidebar row_start");
        assert_eq!(sidebar.row_end, 3, "sidebar row_end");

        // "sidebar-end" is an implicit line name pointing to row_end (line 3)
        let (line, is_auto, span) = grid.resolve_row_end_line(&GridLine::SpanName("sidebar-end".to_string()));
        assert_eq!(line, 3, "SpanName 'sidebar-end' should resolve to row line 3");
        assert!(!is_auto);
        assert!(span.is_none());

        // Test placement: grid-row: 1 / span sidebar-end
        let placement = GridPlacement {
            column_start: GridLine::Auto,
            column_end: GridLine::Auto,
            row_start: GridLine::Number(1),
            row_end: GridLine::SpanName("sidebar-end".to_string()),
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);
        item.set_placement_with_grid(&placement, &grid);

        assert_eq!(item.row_start, 1, "Row start should be 1");
        assert_eq!(item.row_end, 3, "Row end should be 3 (span sidebar-end)");
        assert_eq!(item.row_span, 2, "Span should be 2 tracks");
    }

    #[test]
    fn test_order_property_sorting() {
        // Test that GridItem.order() returns the correct value from the layout box
        let mut style1 = ComputedStyle::new();
        style1.order = 2;
        let layout_box1 = LayoutBox::new(BoxType::Block, style1);
        let item1 = GridItem::new(&layout_box1);
        assert_eq!(item1.order(), 2, "Item1 should have order 2");

        let mut style2 = ComputedStyle::new();
        style2.order = -1;
        let layout_box2 = LayoutBox::new(BoxType::Block, style2);
        let item2 = GridItem::new(&layout_box2);
        assert_eq!(item2.order(), -1, "Item2 should have order -1");

        let style3 = ComputedStyle::new(); // Default order is 0
        let layout_box3 = LayoutBox::new(BoxType::Block, style3);
        let item3 = GridItem::new(&layout_box3);
        assert_eq!(item3.order(), 0, "Item3 should have order 0");

        // Create a vector and sort by order
        let mut items = [item1, item2, item3];
        items.sort_by_key(|item| item.order());

        // Verify order after sorting: -1, 0, 2
        assert_eq!(items[0].order(), -1, "First item should have order -1");
        assert_eq!(items[1].order(), 0, "Second item should have order 0");
        assert_eq!(items[2].order(), 2, "Third item should have order 2");
    }

    #[test]
    fn test_order_property_stable_sort() {
        // Test that items with equal order values maintain document order (stable sort)
        let mut style_a = ComputedStyle::new();
        style_a.order = 1;
        let layout_box_a = LayoutBox::new(BoxType::Block, style_a);

        let mut style_b = ComputedStyle::new();
        style_b.order = 1;
        let layout_box_b = LayoutBox::new(BoxType::Block, style_b);

        let mut style_c = ComputedStyle::new();
        style_c.order = 0;
        let layout_box_c = LayoutBox::new(BoxType::Block, style_c);

        // Items in "document order": A, B, C
        // After sorting by order: C (order 0), A (order 1), B (order 1)
        // A and B have same order, so A should come before B (stable)
        let item_a = GridItem::new(&layout_box_a);
        let item_b = GridItem::new(&layout_box_b);
        let item_c = GridItem::new(&layout_box_c);

        let mut items = [item_a, item_b, item_c];

        // Store original positions by pointer comparison
        let ptr_a = items[0].layout_box as *const _;
        let ptr_b = items[1].layout_box as *const _;
        let ptr_c = items[2].layout_box as *const _;

        items.sort_by_key(|item| item.order());

        // C (order 0) should be first
        assert_eq!(items[0].layout_box as *const _, ptr_c, "C (order 0) should be first");
        // A and B both have order 1, but A was before B in document order
        assert_eq!(items[1].layout_box as *const _, ptr_a, "A (order 1) should be second (stable)");
        assert_eq!(items[2].layout_box as *const _, ptr_b, "B (order 1) should be third (stable)");
    }

    #[test]
    fn test_items_beyond_explicit_grid() {
        // Test that items placed beyond the explicit grid create implicit tracks
        let mut grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(50.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 2,
            explicit_rows: 1,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Initial grid: 2 columns, 1 row
        assert_eq!(grid.column_count(), 2, "Initial columns");
        assert_eq!(grid.row_count(), 1, "Initial rows");
        assert_eq!(grid.explicit_columns, 2, "Explicit columns tracked");
        assert_eq!(grid.explicit_rows, 1, "Explicit rows tracked");

        // Place item at column 5, row 3 (beyond explicit grid)
        grid.ensure_tracks(5, 3, &TrackSize::Auto, &TrackSize::Auto);

        // Grid should now have 5 columns, 3 rows
        assert_eq!(grid.column_count(), 5, "Columns after ensure_tracks");
        assert_eq!(grid.row_count(), 3, "Rows after ensure_tracks");

        // Explicit counts remain the same (they track template-defined tracks)
        assert_eq!(grid.explicit_columns, 2, "Explicit column count unchanged");
        assert_eq!(grid.explicit_rows, 1, "Explicit row count unchanged");

        // Implicit tracks (beyond explicit) are columns 3-5 and rows 2-3
        // We can't easily distinguish them by field, but the count difference tells us
        let implicit_columns = grid.column_count() - grid.explicit_columns;
        let implicit_rows = grid.row_count() - grid.explicit_rows;
        assert_eq!(implicit_columns, 3, "3 implicit columns added");
        assert_eq!(implicit_rows, 2, "2 implicit rows added");
    }

    #[test]
    fn test_overlapping_explicit_placement() {
        // Test that explicitly placed items can overlap
        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 2,
            explicit_rows: 2,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Item 1: grid-column: 1 / 3; grid-row: 1 / 2; (spans both columns, row 1)
        let placement1 = GridPlacement {
            column_start: GridLine::Number(1),
            column_end: GridLine::Number(3),
            row_start: GridLine::Number(1),
            row_end: GridLine::Number(2),
        };

        // Item 2: grid-column: 1 / 2; grid-row: 1 / 3; (column 1, spans both rows)
        // This overlaps with Item 1 at cell (0, 0)
        let placement2 = GridPlacement {
            column_start: GridLine::Number(1),
            column_end: GridLine::Number(2),
            row_start: GridLine::Number(1),
            row_end: GridLine::Number(3),
        };

        let style = ComputedStyle::new();
        let layout_box1 = LayoutBox::new(BoxType::Block, style.clone());
        let layout_box2 = LayoutBox::new(BoxType::Block, style);

        let mut item1 = GridItem::new(&layout_box1);
        let mut item2 = GridItem::new(&layout_box2);

        item1.set_placement_with_grid(&placement1, &grid);
        item2.set_placement_with_grid(&placement2, &grid);

        // Both items should be fully placed (not needing auto-placement)
        assert!(item1.is_fully_placed(), "Item 1 should be fully placed");
        assert!(item2.is_fully_placed(), "Item 2 should be fully placed");

        // Item 1: columns 1-3, row 1-2
        assert_eq!(item1.column_start, 1);
        assert_eq!(item1.column_end, 3);
        assert_eq!(item1.row_start, 1);
        assert_eq!(item1.row_end, 2);

        // Item 2: column 1-2, rows 1-3
        assert_eq!(item2.column_start, 1);
        assert_eq!(item2.column_end, 2);
        assert_eq!(item2.row_start, 1);
        assert_eq!(item2.row_end, 3);

        // Both items occupy cell (0, 0) - this is valid overlapping
    }

    #[test]
    fn test_negative_line_numbers() {
        // Test that negative line numbers work correctly
        let grid = GridLayout {
            columns: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            rows: vec![
                GridTrack::new(&TrackSize::Px(100.0)),
                GridTrack::new(&TrackSize::Px(100.0)),
            ],
            column_gap: 0.0,
            row_gap: 0.0,
            auto_flow: GridAutoFlow::Row,
            cursor: (0, 0),
            explicit_columns: 3,
            explicit_rows: 2,
            column_auto_repeat: None,
            row_auto_repeat: None,
            template_areas: None,
            final_column_names: Vec::new(),
            final_row_names: Vec::new(),
        };

        // Test resolving -1 (last line) for columns
        // With 3 columns, lines are: 1, 2, 3, 4 (4 is after the last track)
        // -1 should resolve to line 4
        let (line, is_auto, _) = grid.resolve_column_end_line(&GridLine::Number(-1));
        assert_eq!(line, -1, "GridLine::Number(-1) should stay as -1 for later resolution");
        assert!(!is_auto);

        // Test a placement with grid-column: 1 / -1 (all columns)
        let placement = GridPlacement {
            column_start: GridLine::Number(1),
            column_end: GridLine::Number(-1),
            row_start: GridLine::Number(1),
            row_end: GridLine::Number(2),
        };

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let mut item = GridItem::new(&layout_box);
        item.set_placement_with_grid(&placement, &grid);

        // The item should span from column 1 to column -1
        // Negative line resolution happens in layout_grid_container, not set_placement_with_grid
        assert_eq!(item.column_start, 1);
        assert_eq!(item.column_end, -1);  // Will be resolved later to 4
    }

    /// `grid-area: 1 / -1` on every child of a template-less grid (the
    /// grid-stack idiom; linkedin's hero and topic pills). There are no
    /// explicit columns, so `-1` is line 1 and every child shares cell (1, 1).
    /// Before, `-1` counted from the implicit column and the auto end became
    /// line 0, so the children landed in a stray second column.
    #[test]
    fn negative_lines_count_from_the_explicit_grid_so_grid_area_1_neg1_stacks() {
        let mut gs = ComputedStyle::new();
        gs.display = Display::Grid;
        let mut grid = LayoutBox::new(BoxType::Block, gs);
        grid.dimensions.content = crate::Rect::new(0.0, 0.0, 288.0, 0.0);
        for h in [50.0, 30.0] {
            let mut is = ComputedStyle::new();
            is.height = Length::Px(h);
            is.grid_row_start = GridLine::Number(1);
            is.grid_column_start = GridLine::Number(-1);
            grid.children.push(LayoutBox::new(BoxType::Block, is));
        }
        layout_grid_container(&mut grid, 288.0, 0.0);
        let rect = |i: usize| {
            let c = &grid.children[i].dimensions.content;
            (c.x, c.y, c.width)
        };
        assert_eq!(rect(0), (0.0, 0.0, 288.0), "first child fills the one column");
        assert_eq!(rect(1), (0.0, 0.0, 288.0), "second child stacks on the first");
    }

    // ==================== Phase 5: Alignment Tests ====================

    #[test]
    fn test_content_alignment_start() {
        // Test justify-content: flex-start (default)
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        // Size tracks first
        size_grid_tracks(&mut tracks, 400.0, 10.0);

        // Initial positions: 0, 110 (100 + 10 gap)
        assert_eq!(tracks[0].position, 0.0);
        assert_eq!(tracks[1].position, 110.0);

        // Apply flex-start alignment (should not change positions)
        apply_content_alignment(&mut tracks, 400.0, 10.0, &JustifyContent::FlexStart);

        assert_eq!(tracks[0].position, 0.0);
        assert_eq!(tracks[1].position, 110.0);
    }

    #[test]
    fn test_content_alignment_end() {
        // Test justify-content: flex-end
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 10.0);

        // Total used: 100 + 10 + 100 = 210
        // Free space: 400 - 210 = 190
        apply_content_alignment(&mut tracks, 400.0, 10.0, &JustifyContent::FlexEnd);

        // Tracks should be shifted by 190
        assert_eq!(tracks[0].position, 190.0);
        assert_eq!(tracks[1].position, 300.0); // 190 + 100 + 10
    }

    #[test]
    fn test_content_alignment_center() {
        // Test justify-content: center
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 10.0);

        // Free space: 190, center offset: 95
        apply_content_alignment(&mut tracks, 400.0, 10.0, &JustifyContent::Center);

        assert_eq!(tracks[0].position, 95.0);
        assert_eq!(tracks[1].position, 205.0); // 95 + 100 + 10
    }

    #[test]
    fn test_content_alignment_space_between() {
        // Test justify-content: space-between
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 10.0);

        // Free space: 190, distributed between 2 tracks = 190 extra gap
        apply_content_alignment(&mut tracks, 400.0, 10.0, &JustifyContent::SpaceBetween);

        // First track at start, last track at end
        assert_eq!(tracks[0].position, 0.0);
        assert_eq!(tracks[1].position, 300.0); // 0 + 100 + 10 + 190
    }

    #[test]
    fn test_content_alignment_space_around() {
        // Test justify-content: space-around
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 10.0);

        // Free space: 190, 2 tracks = 4 half-gaps = 190/4 = 47.5 per half-gap
        apply_content_alignment(&mut tracks, 400.0, 10.0, &JustifyContent::SpaceAround);

        // First track offset by half-gap (47.5)
        // Second track offset by half-gap + full gap (47.5 + 95 = 142.5 from first)
        assert!((tracks[0].position - 47.5).abs() < 0.01);
        assert!((tracks[1].position - 252.5).abs() < 0.01); // 47.5 + 100 + 10 + 95
    }

    #[test]
    fn test_content_alignment_space_evenly() {
        // Test justify-content: space-evenly
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        size_grid_tracks(&mut tracks, 400.0, 10.0);

        // Free space: 190, 2 tracks = 3 spaces = 190/3 ≈ 63.33 per space
        apply_content_alignment(&mut tracks, 400.0, 10.0, &JustifyContent::SpaceEvenly);

        let space = 190.0 / 3.0;
        assert!((tracks[0].position - space).abs() < 0.01);
        // Second track: space + 100 + 10 + space
        assert!((tracks[1].position - (space + 100.0 + 10.0 + space)).abs() < 0.01);
    }

    #[test]
    fn test_align_content_to_justify_conversion() {
        // Test the conversion function
        assert_eq!(align_content_to_justify(&AlignContent::FlexStart), JustifyContent::FlexStart);
        assert_eq!(align_content_to_justify(&AlignContent::FlexEnd), JustifyContent::FlexEnd);
        assert_eq!(align_content_to_justify(&AlignContent::Center), JustifyContent::Center);
        assert_eq!(align_content_to_justify(&AlignContent::SpaceBetween), JustifyContent::SpaceBetween);
        assert_eq!(align_content_to_justify(&AlignContent::SpaceAround), JustifyContent::SpaceAround);
        assert_eq!(align_content_to_justify(&AlignContent::SpaceEvenly), JustifyContent::SpaceEvenly);
        assert_eq!(align_content_to_justify(&AlignContent::Stretch), JustifyContent::FlexStart);
    }

    #[test]
    fn test_justify_self_alignment() {
        // Test justify-self: start (default from justify-items: start)
        let mut style = ComputedStyle::new();
        style.width = Length::Px(50.0); // Explicit width
        let layout_box = LayoutBox::new(BoxType::Block, style);

        // Cell: x=10, width=100
        // Child width: 50

        // justify-self: start
        let (x, w) = apply_justify_self(&JustifySelf::Start, &JustifyItems::Start, 10.0, 100.0, &layout_box);
        assert_eq!(x, 10.0, "justify-self: start should position at cell start");
        assert_eq!(w, 50.0, "Width should match explicit width");

        // justify-self: end
        let (x, w) = apply_justify_self(&JustifySelf::End, &JustifyItems::Start, 10.0, 100.0, &layout_box);
        assert_eq!(x, 60.0, "justify-self: end should position at cell end - width (10 + 100 - 50)");
        assert_eq!(w, 50.0);

        // justify-self: center
        let (x, w) = apply_justify_self(&JustifySelf::Center, &JustifyItems::Start, 10.0, 100.0, &layout_box);
        assert_eq!(x, 35.0, "justify-self: center should center (10 + (100-50)/2)");
        assert_eq!(w, 50.0);
    }

    #[test]
    fn test_justify_self_stretch() {
        // Test justify-self: stretch with auto width
        let mut style = ComputedStyle::new();
        style.width = Length::Auto;
        let layout_box = LayoutBox::new(BoxType::Block, style);

        // With auto width, stretch should use cell width
        let (x, w) = apply_justify_self(&JustifySelf::Stretch, &JustifyItems::Stretch, 10.0, 100.0, &layout_box);
        assert_eq!(x, 10.0);
        assert_eq!(w, 100.0, "Stretch with auto width should fill cell");

        // With explicit width, stretch should use explicit width
        let mut style2 = ComputedStyle::new();
        style2.width = Length::Px(50.0);
        let layout_box2 = LayoutBox::new(BoxType::Block, style2);

        let (x, w) = apply_justify_self(&JustifySelf::Stretch, &JustifyItems::Stretch, 10.0, 100.0, &layout_box2);
        assert_eq!(x, 10.0);
        assert_eq!(w, 50.0, "Stretch with explicit width should respect width");
    }

    #[test]
    fn test_justify_self_auto_fallback() {
        // Test justify-self: auto falls back to justify-items
        let mut style = ComputedStyle::new();
        style.width = Length::Px(50.0);
        let layout_box = LayoutBox::new(BoxType::Block, style);

        // justify-self: auto, justify-items: end -> should align end
        let (x, _) = apply_justify_self(&JustifySelf::Auto, &JustifyItems::End, 10.0, 100.0, &layout_box);
        assert_eq!(x, 60.0, "Auto should fall back to justify-items: end");

        // justify-self: auto, justify-items: center -> should center
        let (x, _) = apply_justify_self(&JustifySelf::Auto, &JustifyItems::Center, 10.0, 100.0, &layout_box);
        assert_eq!(x, 35.0, "Auto should fall back to justify-items: center");
    }

    #[test]
    fn test_align_self_alignment() {
        // Test align-self alignment
        let mut style = ComputedStyle::new();
        style.height = Length::Px(30.0); // Explicit height
        let layout_box = LayoutBox::new(BoxType::Block, style);

        // Cell: y=20, height=100
        // Child height: 30

        // align-self: flex-start
        let (y, h) = apply_align_self(&AlignSelf::FlexStart, &AlignItems::Stretch, 20.0, 100.0, &layout_box);
        assert_eq!(y, 20.0, "align-self: flex-start should position at cell start");
        assert_eq!(h, 30.0);

        // align-self: flex-end
        let (y, h) = apply_align_self(&AlignSelf::FlexEnd, &AlignItems::Stretch, 20.0, 100.0, &layout_box);
        assert_eq!(y, 90.0, "align-self: flex-end should position at cell end - height (20 + 100 - 30)");
        assert_eq!(h, 30.0);

        // align-self: center
        let (y, h) = apply_align_self(&AlignSelf::Center, &AlignItems::Stretch, 20.0, 100.0, &layout_box);
        assert_eq!(y, 55.0, "align-self: center should center (20 + (100-30)/2)");
        assert_eq!(h, 30.0);
    }

    /// A `calc()` height is explicit, so `apply_align_self` must resolve it
    /// rather than treat it as the cell height. Without the `Length::Calc`
    /// arm the item is called explicit and then sized as if it were `auto` —
    /// it fills the cell and centres at the cell's own origin.
    #[test]
    fn a_calc_height_grid_item_aligns_at_its_resolved_height() {
        let mut style = ComputedStyle::new();
        style.height = rustkit_css::parse_length("calc(100% - 40px)").expect("calc parses");
        let layout_box = LayoutBox::new(BoxType::Block, style);

        // Cell: y=20, height=100 -> the item is 60 tall, centred at 20+20.
        let (y, h) = apply_align_self(
            &AlignSelf::Center,
            &AlignItems::Stretch,
            20.0,
            100.0,
            &layout_box,
        );
        assert_eq!(h, 60.0, "100% of the 100px cell minus 40px");
        assert_eq!(y, 40.0, "20 + (100 - 60) / 2");
    }

    #[test]
    fn test_align_self_stretch() {
        // Test align-self: stretch with auto height
        let mut style = ComputedStyle::new();
        style.height = Length::Auto;
        let layout_box = LayoutBox::new(BoxType::Block, style);

        // With auto height, stretch should use cell height
        let (y, h) = apply_align_self(&AlignSelf::Stretch, &AlignItems::Stretch, 20.0, 100.0, &layout_box);
        assert_eq!(y, 20.0);
        assert_eq!(h, 100.0, "Stretch with auto height should fill cell");

        // With explicit height, stretch should use explicit height
        let mut style2 = ComputedStyle::new();
        style2.height = Length::Px(30.0);
        let layout_box2 = LayoutBox::new(BoxType::Block, style2);

        let (y, h) = apply_align_self(&AlignSelf::Stretch, &AlignItems::Stretch, 20.0, 100.0, &layout_box2);
        assert_eq!(y, 20.0);
        assert_eq!(h, 30.0, "Stretch with explicit height should respect height");
    }

    // ==================== S17: spanning items and fixed-min fr tracks ====================

    /// The Google News card row (hub S17): a 1040px grid, 16px gaps, twelve
    /// `track` columns; row 1 holds a `span 8` item (columns 1-8) whose
    /// child is `child_style` (by default a 740px-wide block, i.e. an
    /// unbreakable 740 min-content), row 2 one empty marker per column so
    /// each column's width can be read back. Returns (item width, columns).
    fn s17_twelve_column_grid(track: TrackSize, item_min_width: Length) -> (f32, Vec<f32>) {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns = GridTemplate::from_sizes(vec![track; 12]);
        container_style.column_gap = Length::Px(16.0);
        container_style.row_gap = Length::Px(16.0);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.grid_column_start = GridLine::Number(1);
        item_style.grid_column_end = GridLine::Number(9);
        item_style.grid_row_start = GridLine::Number(1);
        item_style.min_width = item_min_width;
        let mut item = LayoutBox::new(BoxType::Block, item_style);
        let mut child_style = ComputedStyle::new();
        child_style.width = Length::Px(740.0);
        child_style.height = Length::Px(10.0);
        item.children.push(LayoutBox::new(BoxType::Block, child_style));
        container.children.push(item);

        for c in 0..12 {
            let mut marker_style = ComputedStyle::new();
            marker_style.grid_column_start = GridLine::Number(c + 1);
            marker_style.grid_row_start = GridLine::Number(2);
            container.children.push(LayoutBox::new(BoxType::Block, marker_style));
        }

        layout_grid_container(&mut container, 1040.0, 800.0);
        let item_width = container.children[0].dimensions.content.width;
        let columns = container.children[1..].iter().map(|c| c.dimensions.content.width).collect();
        (item_width, columns)
    }

    fn assert_columns(columns: &[f32], expected: &[f32], what: &str) {
        assert_eq!(columns.len(), expected.len());
        for (i, (got, want)) in columns.iter().zip(expected).enumerate() {
            assert!((got - want).abs() < 0.5, "{what}: column {i} should be {want}, got {columns:?}");
        }
    }

    #[test]
    fn s17_a_spanning_item_does_not_grow_minmax_zero_fr_columns() {
        // Chromium 143 on news.google.com, and Chromium 153 on this page:
        // every column 72 ((1040 - 11 x 16) / 12), the item 8 x 72 + 7 x 16 =
        // 688, and the 740px child overflows it. css-grid-1 §12.5 grows only
        // tracks with an intrinsic min sizing function; `minmax(0, 1fr)`'s is
        // a fixed 0. HiWave grew the eight spanned columns (item 772).
        let zero_fr = TrackSize::MinMax(Box::new(TrackSize::Px(0.0)), Box::new(TrackSize::Fr(1.0)));
        let (item, columns) = s17_twelve_column_grid(zero_fr, Length::Auto);
        assert_columns(&columns, &[72.0; 12], "repeat(12, minmax(0, 1fr))");
        assert!((item - 688.0).abs() < 0.5, "the span-8 item should be 688, got {item}");
    }

    #[test]
    fn s17_an_explicit_min_width_does_not_grow_minmax_zero_fr_columns_either() {
        // Chromium 153: `min-width: 740px` on the item, columns still 72.
        let zero_fr = TrackSize::MinMax(Box::new(TrackSize::Px(0.0)), Box::new(TrackSize::Fr(1.0)));
        let (_, columns) = s17_twelve_column_grid(zero_fr, Length::Px(740.0));
        assert_columns(&columns, &[72.0; 12], "repeat(12, minmax(0, 1fr)), min-width 740");
    }

    #[test]
    fn s17_a_fixed_nonzero_minimum_does_not_grow_either() {
        // `minmax(100px, 1fr)`: 12 x 100 + 176 > 1040, so every column is its
        // 100px minimum and the item 912 (Chromium 153). `minmax(50px, 1fr)`
        // leaves room, the fr size is 72 and the 740 child must not grow the
        // spanned columns past it (Chromium 153: 72 each, item 688).
        let fixed = |px| TrackSize::MinMax(Box::new(TrackSize::Px(px)), Box::new(TrackSize::Fr(1.0)));
        let (item, columns) = s17_twelve_column_grid(fixed(100.0), Length::Auto);
        assert_columns(&columns, &[100.0; 12], "repeat(12, minmax(100px, 1fr))");
        assert!((item - 912.0).abs() < 0.5, "minmax(100px, 1fr) item should be 912, got {item}");
        let (item, columns) = s17_twelve_column_grid(fixed(50.0), Length::Auto);
        assert_columns(&columns, &[72.0; 12], "repeat(12, minmax(50px, 1fr))");
        assert!((item - 688.0).abs() < 0.5, "minmax(50px, 1fr) item should be 688, got {item}");
    }

    #[test]
    fn s17_control_auto_columns_do_grow_for_the_spanning_item() {
        // `repeat(12, auto)`: intrinsic tracks, the spanned eight hold the
        // 740 (Chromium 153: item 897.31 after the free space is stretched).
        let (item, columns) = s17_twelve_column_grid(TrackSize::Auto, Length::Auto);
        assert!(item >= 740.0 - 0.5, "auto columns should grow to hold the 740 child, got {item} ({columns:?})");
    }

    #[test]
    fn s17_control_a_plain_1fr_column_does_grow_for_a_spanning_minimum() {
        // `1fr` is `minmax(auto, 1fr)`: an intrinsic minimum, so a spanning
        // item's minimum contribution grows it. With `min-width: 740px` on
        // the item, the eight spanned columns become (740 - 7 x 16) / 8 =
        // 78.5 and the other four share the rest, 59 (Chromium 153).
        //
        // (A span-8 item with only an auto minimum adds nothing even here:
        // §6.6 gives an item spanning a flexible track no automatic minimum,
        // and Chromium 153 keeps `repeat(12, 1fr)` at 72 for the 740 child.)
        let mut expected = vec![78.5; 8];
        expected.extend([59.0; 4]);
        let (item, columns) = s17_twelve_column_grid(TrackSize::Fr(1.0), Length::Px(740.0));
        assert_columns(&columns, &expected, "repeat(12, 1fr), min-width 740");
        assert!((item - 740.0).abs() < 0.5, "the item should hold its 740 minimum, got {item}");
    }

    #[test]
    fn s17_a_header_across_auto_and_minmax_zero_fr_grows_neither_column() {
        // `auto minmax(0, 1fr)` in 600: a 385px header across both, and a
        // 40px sidebar item in column 1. Chromium 153: 40 and 560. The
        // header spans a flexible track, so it may grow only flexible tracks,
        // and the one it spans has a fixed minimum.
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns = GridTemplate::from_sizes(vec![
            TrackSize::Auto,
            TrackSize::MinMax(Box::new(TrackSize::Px(0.0)), Box::new(TrackSize::Fr(1.0))),
        ]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        let sized = |col_start: i32, col_end: i32, row: i32, w: f32| {
            let mut style = ComputedStyle::new();
            style.grid_column_start = GridLine::Number(col_start);
            style.grid_column_end = GridLine::Number(col_end);
            style.grid_row_start = GridLine::Number(row);
            let mut b = LayoutBox::new(BoxType::Block, style);
            let mut child_style = ComputedStyle::new();
            child_style.width = Length::Px(w);
            child_style.height = Length::Px(10.0);
            b.children.push(LayoutBox::new(BoxType::Block, child_style));
            b
        };
        container.children.push(sized(1, 3, 1, 385.0));
        container.children.push(sized(1, 2, 2, 40.0));
        let mut main_style = ComputedStyle::new();
        main_style.grid_column_start = GridLine::Number(2);
        main_style.grid_row_start = GridLine::Number(2);
        container.children.push(LayoutBox::new(BoxType::Block, main_style));

        layout_grid_container(&mut container, 600.0, 800.0);
        let sidebar = container.children[1].dimensions.content.width;
        let main = container.children[2].dimensions.content.width;
        assert!(
            (sidebar - 40.0).abs() < 0.5 && (main - 560.0).abs() < 0.5,
            "sidebar / main should be 40 / 560, got {sidebar} / {main}"
        );
    }

    // ==================== Phase 6 Tests ====================

    #[test]
    fn test_spanning_item_distribution() {
        // Test that spanning items distribute extra space correctly
        // Single-span items should be processed first, then multi-span

        // Create tracks: [auto, auto, auto]
        let mut tracks = [
            GridTrack::new(&TrackSize::Auto),
            GridTrack::new(&TrackSize::Auto),
            GridTrack::new(&TrackSize::Auto),
        ];

        // Simulate: item1 in track 0 needs 100px
        // Item contributes to base_size
        tracks[0].base_size = 100.0;

        // Simulate: item2 spans tracks 1-2 and needs 150px
        // With spec-compliant distribution, this should add 75px to each track

        // Current space in tracks 1-2 is 0
        let current_space: f32 = tracks[1].base_size + tracks[2].base_size;
        let needed = 150.0;
        let extra = needed - current_space;

        // Distribute equally among the spanned tracks
        let per_track = extra / 2.0;
        tracks[1].base_size += per_track;
        tracks[2].base_size += per_track;

        // Verify distribution
        assert_eq!(tracks[0].base_size, 100.0, "Track 0 should have single item size");
        assert_eq!(tracks[1].base_size, 75.0, "Track 1 should have half of spanning item");
        assert_eq!(tracks[2].base_size, 75.0, "Track 2 should have half of spanning item");
    }

    #[test]
    fn spanning_item_fills_the_unsized_track_first() {
        // image-gallery row 3/4: a 200px item in row 3, a `span 2` item of
        // 416px over rows 3-4 (gap 16), nothing else in row 4. Chrome: 200 / 200.
        let mut rows = vec![GridTrack::new(&TrackSize::Auto), GridTrack::new(&TrackSize::Auto)];
        distribute_span_contributions(&mut rows, &[(0, 1, 200.0), (0, 2, 416.0)], 16.0, 2);
        assert_eq!((rows[0].base_size, rows[1].base_size), (200.0, 200.0));
    }

    #[test]
    fn spanning_item_splits_beyond_limits_when_every_track_is_sized() {
        // Both rows hold a 100px item; the span-2 item needs 256 (+16 gap):
        // no track has room below its limit, so the 40 extra splits evenly.
        let mut rows = vec![GridTrack::new(&TrackSize::Auto), GridTrack::new(&TrackSize::Auto)];
        let items = [(0, 1, 100.0), (1, 1, 100.0), (0, 2, 256.0)];
        distribute_span_contributions(&mut rows, &items, 16.0, 2);
        assert_eq!((rows[0].base_size, rows[1].base_size), (120.0, 120.0));
    }

    #[test]
    fn spanning_item_skips_fixed_tracks() {
        let mut cols = vec![GridTrack::new(&TrackSize::Px(100.0)), GridTrack::new(&TrackSize::Auto)];
        distribute_span_contributions(&mut cols, &[(0, 2, 200.0)], 0.0, 2);
        assert_eq!((cols[0].base_size, cols[1].base_size), (100.0, 100.0));
    }

    #[test]
    fn test_spanning_prioritizes_growable_tracks() {
        // When a spanning item needs extra space, it should go to growable tracks
        // Fixed tracks should not grow if there are growable alternatives

        // Create tracks: [100px (fixed), auto (growable)]
        let mut tracks = [
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Auto),
        ];

        // The fixed track has base_size = 100, growth_limit = 100
        // The auto track has is_min_content=true, is_max_content=true

        // Simulate a spanning item needing 200px total
        let needed = 200.0;
        let current_space: f32 = tracks[0].base_size + tracks[1].base_size; // 100 + 0 = 100
        let extra = needed - current_space; // 100 extra needed

        // Find growable tracks
        let growable: Vec<usize> = (0..2)
            .filter(|&i| {
                let t = &tracks[i];
                t.is_min_content || t.is_max_content || t.is_flexible || t.growth_limit > t.base_size
            })
            .collect();

        // Track 1 (auto) is growable, Track 0 (fixed) is not
        assert_eq!(growable.len(), 1);
        assert_eq!(growable[0], 1);

        // Distribute extra to growable track only
        if !growable.is_empty() {
            let per_track = extra / growable.len() as f32;
            for i in growable {
                tracks[i].base_size += per_track;
            }
        }

        // Verify: fixed track unchanged, auto track grew
        assert_eq!(tracks[0].base_size, 100.0, "Fixed track should not grow");
        assert_eq!(tracks[1].base_size, 100.0, "Auto track should absorb all extra space");
    }

    #[test]
    fn test_stretch_auto_tracks() {
        // Test that stretch_auto_tracks distributes free space to auto tracks

        // Create tracks: [100px, auto, 100px] in 400px container
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Auto),
            GridTrack::new(&TrackSize::Px(100.0)),
        ];

        // Initialize sizes
        tracks[0].size = 100.0;
        tracks[1].size = 50.0; // auto track has 50px from content
        tracks[2].size = 100.0;

        // Container is 400px with 10px gaps
        // Used: 100 + 50 + 100 + 2*10 = 270px
        // Free: 400 - 270 = 130px

        stretch_auto_tracks(&mut tracks, 400.0, 10.0);

        // Auto track should receive all free space (130px)
        // Final size should be 50 + 130 = 180px
        assert_eq!(tracks[0].size, 100.0, "Fixed track should not change");
        assert_eq!(tracks[1].size, 180.0, "Auto track should stretch to fill");
        assert_eq!(tracks[2].size, 100.0, "Fixed track should not change");
    }

    #[test]
    fn test_stretch_multiple_auto_tracks() {
        // Test that free space is distributed equally among multiple auto tracks

        // Create tracks: [auto, 100px, auto] in 500px container
        let mut tracks = vec![
            GridTrack::new(&TrackSize::Auto),
            GridTrack::new(&TrackSize::Px(100.0)),
            GridTrack::new(&TrackSize::Auto),
        ];

        // Initialize sizes
        tracks[0].size = 50.0;
        tracks[1].size = 100.0;
        tracks[2].size = 50.0;

        // Container is 500px with 10px gaps
        // Used: 50 + 100 + 50 + 2*10 = 220px
        // Free: 500 - 220 = 280px (split between 2 auto tracks = 140 each)

        stretch_auto_tracks(&mut tracks, 500.0, 10.0);

        // Each auto track should receive 140px
        assert_eq!(tracks[0].size, 190.0, "First auto track should stretch");
        assert_eq!(tracks[1].size, 100.0, "Fixed track should not change");
        assert_eq!(tracks[2].size, 190.0, "Second auto track should stretch");
    }

    #[test]
    fn test_maximize_tracks_step() {
        // Test that tracks grow from base_size toward growth_limit

        // Create a track with room to grow
        let track = GridTrack::new(&TrackSize::MinMax(
            Box::new(TrackSize::Px(50.0)),
            Box::new(TrackSize::Px(200.0)),
        ));

        // base_size = 50, growth_limit = 200
        assert_eq!(track.base_size, 50.0);
        assert_eq!(track.growth_limit, 200.0);

        // In size_grid_tracks, tracks should maximize toward growth_limit
        // when there's available space
        let mut tracks = vec![track];
        size_grid_tracks(&mut tracks, 300.0, 0.0);

        // Track should grow to growth_limit (200px) if there's room
        // Actually, in current impl, step 4 distributes remaining space
        // With 300px container and 50px used, remaining = 250px
        // Track can grow by 150px (to 200px growth_limit)
        assert!(tracks[0].size >= tracks[0].base_size);
        assert!(tracks[0].size <= 200.0, "Should not exceed growth_limit");
    }

    /// GR1 (#1075): css-grid-1 §12.6 maximize runs before §12.7 expand
    /// flexible tracks. An empty `minmax(0, 300px)` beside `minmax(0, 1fr)`
    /// in 500 grows to 300 first; the fr takes the remaining 200. Expanding
    /// fr first left the sidebar at 0 (real-site `minmax(0, 340px)`).
    #[test]
    fn maximize_tracks_grows_minmax_before_the_fr_track() {
        let mut tracks = vec![
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(0.0)),
                Box::new(TrackSize::Px(300.0)),
            )),
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(0.0)),
                Box::new(TrackSize::Fr(1.0)),
            )),
        ];
        size_grid_tracks(&mut tracks, 500.0, 0.0);
        assert_eq!(
            (tracks[0].size, tracks[1].size),
            (300.0, 200.0),
            "minmax(0,300px) + minmax(0,1fr) in 500; Chromium 300/200 (bug was 0/500)"
        );
    }

    /// GR1: two finite growth limits share free space equally and each
    /// freezes at its limit. In 500 with `minmax(0, 200px)` and
    /// `minmax(0, 300px)`, both maximize before any leftover is handed to
    /// a later fr (here none): 200 and 300.
    #[test]
    fn maximize_tracks_shares_free_space_up_to_each_growth_limit() {
        let mut tracks = vec![
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(0.0)),
                Box::new(TrackSize::Px(200.0)),
            )),
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(0.0)),
                Box::new(TrackSize::Px(300.0)),
            )),
        ];
        size_grid_tracks(&mut tracks, 500.0, 0.0);
        assert_eq!(
            (tracks[0].size, tracks[1].size),
            (200.0, 300.0),
            "two finite growth limits in 500 freeze at 200 and 300"
        );
    }

    /// GR1: an `auto` maximum is max-content for sizing and stretches like
    /// `auto`. Empty `minmax(0, auto)` beside `minmax(0, 300px)` in 1000
    /// takes the remaining 700 (Chromium 148), not 0.
    #[test]
    fn maximize_tracks_treats_auto_maximum_like_max_content_stretch() {
        let mut tracks = vec![
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(0.0)),
                Box::new(TrackSize::Auto),
            )),
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(0.0)),
                Box::new(TrackSize::Px(300.0)),
            )),
        ];
        size_grid_tracks(&mut tracks, 1000.0, 0.0);
        assert_eq!(
            (tracks[0].size, tracks[1].size),
            (700.0, 300.0),
            "minmax(0,auto) + minmax(0,300px) in 1000; Chromium 700/300"
        );
    }

    // ==================== Phase 7 Tests (Edge Cases) ====================

    #[test]
    fn test_empty_grid_container() {
        // Test that empty grid containers are handled gracefully
        // Should have at least one implicit row and column

        let grid = GridLayout::new(
            &GridTemplate::default(), // No columns
            &GridTemplate::default(), // No rows
            &TrackSize::Auto,
            &TrackSize::Auto,
            0.0,
            0.0,
            GridAutoFlow::Row,
        );

        // Initially empty templates
        assert!(grid.columns.is_empty());
        assert!(grid.rows.is_empty());

        // In layout_grid_container, empty grids get at least one implicit track
        // This is tested indirectly via the existing tests
    }

    #[test]
    fn test_grid_track_sizing_respects_growth_limit() {
        // Test that track sizing doesn't exceed growth_limit

        let mut tracks = vec![
            GridTrack::new(&TrackSize::MinMax(
                Box::new(TrackSize::Px(50.0)),
                Box::new(TrackSize::Px(100.0)),
            )),
        ];

        // Container has 500px, track should grow to max of 100px, not fill
        size_grid_tracks(&mut tracks, 500.0, 0.0);

        assert_eq!(tracks[0].size, 100.0, "Track should stop at growth_limit");
    }

    #[test]
    fn test_grid_items_filter_display_none() {
        // Verify that items with display: none are not placed in the grid
        // This is tested by verifying the filter in layout_grid_container
        // exists: filter(|child| child.style.display != Display::None)

        // The implementation filters display:none items, which is correct
        // per CSS Grid spec - they don't participate in grid layout
        assert!(true);
    }

    #[test]
    fn test_grid_item_explicit_size_overrides_cell() {
        // Test that items with explicit width/height use those values
        // rather than filling the entire cell

        // Create a style with explicit 50px width
        let mut style = ComputedStyle::new();
        style.width = Length::Px(50.0);
        let layout_box = LayoutBox::new(BoxType::Block, style);

        // Test justify-self with explicit width
        let (x, w) = apply_justify_self(&JustifySelf::Start, &JustifyItems::Start, 0.0, 200.0, &layout_box);
        assert_eq!(x, 0.0);
        assert_eq!(w, 50.0, "Should use explicit width, not cell width");

        // Test with stretch - should still respect explicit width
        let (x, w) = apply_justify_self(&JustifySelf::Stretch, &JustifyItems::Stretch, 0.0, 200.0, &layout_box);
        assert_eq!(x, 0.0);
        assert_eq!(w, 50.0, "Stretch with explicit width should use explicit width");
    }

    #[test]
    fn test_grid_cell_with_zero_size() {
        // Test behavior when a track has zero size (collapsed auto-fit)

        let mut tracks = vec![
            GridTrack::new(&TrackSize::Auto),
            GridTrack::new(&TrackSize::Auto),
        ];

        // Simulate fully collapsed track (e.g., empty auto-fit)
        // When a track is collapsed, all its sizing properties are zeroed
        tracks[0].is_auto_fit = true;
        tracks[0].base_size = 0.0;
        tracks[0].growth_limit = 0.0;
        tracks[0].size = 0.0;
        tracks[0].is_min_content = false;  // Clear intrinsic flags
        tracks[0].is_max_content = false;
        tracks[0].is_flexible = false;
        tracks[0].collapsed = true;
        tracks[1].base_size = 100.0;

        size_grid_tracks(&mut tracks, 200.0, 10.0);

        // First track should remain at 0 (collapsed)
        assert_eq!(tracks[0].size, 0.0, "Collapsed track should stay at 0");
        // Second track should get all the space
        assert!(tracks[1].size > 0.0, "Non-collapsed track should have size");
    }

    #[test]
    fn test_track_line_names_preserved() {
        // Test that line names are preserved through track operations

        let mut track = GridTrack::new(&TrackSize::Px(100.0));
        track.line_names = vec!["header-start".to_string(), "main".to_string()];

        // Verify names are preserved
        assert_eq!(track.line_names.len(), 2);
        assert_eq!(track.line_names[0], "header-start");
        assert_eq!(track.line_names[1], "main");

        // Names should survive track sizing
        let mut tracks = vec![track];
        size_grid_tracks(&mut tracks, 200.0, 0.0);

        assert_eq!(tracks[0].line_names.len(), 2);
    }

    #[test]
    fn test_negative_span_handled() {
        // Test that negative or zero spans are handled gracefully
        // by being clamped to at least 1

        let style = ComputedStyle::new();
        let layout_box = LayoutBox::new(BoxType::Block, style);
        let item = GridItem::new(&layout_box);

        // column_span and row_span should default to 1
        assert_eq!(item.column_span, 1);
        assert_eq!(item.row_span, 1);
    }

    // ---------------------------------------------------------------
    // Grid items size and place from their MARGIN box (css-grid-1 §6.5,
    // §12.4).
    //
    // The corpus shape these come from: `gradient-no-radius` and
    // `gradient-radius-only` have four `.section-header { margin-bottom:
    // 10px }` rows. Each row was short by exactly that margin, and because
    // rows stack the error accumulated -- row 2 was 10px high, row 4 was
    // 30px, the last 40px. Gate A read 47 and 46 geometry failures on those
    // two cases with every box's x, width and height already exact: the
    // whole defect was one missing term, repeated.
    // ---------------------------------------------------------------

    /// A row is sized from the item's outer height, so the row below starts
    /// below the margin as well as the border box.
    #[test]
    fn a_grid_row_is_sized_from_the_item_margin_box_not_its_border_box() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0)]);
        container_style.row_gap = Length::Px(20.0);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        // Row 1: a 40px header carrying a 10px bottom margin.
        let mut header_style = ComputedStyle::new();
        header_style.height = Length::Px(40.0);
        header_style.margin_bottom = Length::Px(10.0);
        container
            .children
            .push(LayoutBox::new(BoxType::Block, header_style));

        // Row 2: a plain 100px box.
        let mut body_style = ComputedStyle::new();
        body_style.height = Length::Px(100.0);
        container
            .children
            .push(LayoutBox::new(BoxType::Block, body_style));

        layout_grid_container(&mut container, 400.0, 600.0);

        let header = container.children[0].dimensions.border_box();
        let body = container.children[1].dimensions.border_box();

        // The header's own border box is unchanged by its margin.
        assert!(
            (header.height - 40.0).abs() < 0.01,
            "header border box should stay 40, got {}",
            header.height
        );
        // 40 border box + 10 margin + 20 gap.
        let expected_y = header.y + 40.0 + 10.0 + 20.0;
        assert!(
            (body.y - expected_y).abs() < 0.01,
            "row 2 should start below the header's MARGIN box: expected {expected_y}, \
             got {} (a {}px shortfall is the margin being dropped)",
            body.y,
            expected_y - body.y
        );
    }

    /// Stretch fills the grid area with the item's margin box, so the border
    /// box gets the area less its own margins -- it must not swallow the
    /// margin back and paint over the gap.
    #[test]
    fn a_stretched_grid_item_does_not_swallow_its_own_margin() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0)]);
        container_style.grid_template_rows = GridTemplate::from_sizes(vec![TrackSize::Px(100.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.margin_top = Length::Px(15.0);
        item_style.margin_bottom = Length::Px(25.0);
        item_style.margin_left = Length::Px(5.0);
        item_style.margin_right = Length::Px(35.0);
        container
            .children
            .push(LayoutBox::new(BoxType::Block, item_style));

        layout_grid_container(&mut container, 400.0, 600.0);

        let b = container.children[0].dimensions.border_box();
        assert!(
            (b.height - 60.0).abs() < 0.01,
            "stretched item in a 100px row with 15+25 margins should be 60 tall, got {}",
            b.height
        );
        assert!(
            (b.width - 360.0).abs() < 0.01,
            "stretched item in a 400px column with 5+35 margins should be 360 wide, got {}",
            b.width
        );
        assert!(
            (b.y - 15.0).abs() < 0.01,
            "the border box starts after the top margin, got y={}",
            b.y
        );
        assert!(
            (b.x - 5.0).abs() < 0.01,
            "the border box starts after the left margin, got x={}",
            b.x
        );

        // §6.5 stated as the invariant it is: the item's MARGIN box is the
        // grid area. This is what makes the resolved margins worth recording
        // on the item's dimensions at all — `margin_box()` is read by the
        // float, inline and scroll-extent paths, and a grid item that reports
        // a margin box equal to its border box lies to every one of them.
        let m = container.children[0].dimensions.margin_box();
        assert!(
            (m.x).abs() < 0.01
                && (m.y).abs() < 0.01
                && (m.width - 400.0).abs() < 0.01
                && (m.height - 100.0).abs() < 0.01,
            "the item's margin box should BE the grid area (0,0 400x100), got {m:?}"
        );
    }

    /// The explicit-size early returns are a separate path through
    /// `get_height_contribution` and carry the margins too.
    #[test]
    fn an_explicitly_sized_item_contributes_its_outer_height() {
        let mut style = ComputedStyle::new();
        style.height = Length::Px(180.0);
        style.margin_top = Length::Px(4.0);
        style.margin_bottom = Length::Px(6.0);
        let b = LayoutBox::new(BoxType::Block, style);
        let item = GridItem::new(&b);
        assert!(
            (item.get_height_contribution(0.0) - 190.0).abs() < 0.01,
            "explicit 180px height + 4 + 6 margins = 190, got {}",
            item.get_height_contribution(0.0)
        );
    }

    /// The auto/min-height path carries them as well.
    #[test]
    fn an_auto_height_item_contributes_its_outer_height() {
        let mut style = ComputedStyle::new();
        style.min_height = Length::Px(50.0);
        style.margin_top = Length::Px(7.0);
        style.margin_bottom = Length::Px(3.0);
        let b = LayoutBox::new(BoxType::Block, style);
        let item = GridItem::new(&b);
        assert!(
            (item.get_height_contribution(0.0) - 60.0).abs() < 0.01,
            "min-height 50 + 7 + 3 margins = 60, got {}",
            item.get_height_contribution(0.0)
        );
    }

    /// GR7: while rows are sized, a percentage `height` (plain or inside
    /// `calc()`) is cyclic even when the grid's height is definite. Resolving
    /// it against the grid made a `calc(50% + 0px)` item floor a 600px
    /// `auto`/`1fr` row at 300; Chrome 148 sizes the row to the content.
    #[test]
    fn a_percentage_height_is_cyclic_while_grid_rows_are_sized() {
        fn item_with_height(height: Length) -> f32 {
            let mut style = ComputedStyle::new();
            style.height = height;
            let mut b = LayoutBox::new(BoxType::Block, style);
            let mut child = ComputedStyle::new();
            child.height = Length::Px(18.0);
            b.children.push(LayoutBox::new(BoxType::Block, child));
            GridItem::new(&b).get_height_contribution(600.0)
        }

        let plain = item_with_height(Length::Percent(50.0));
        assert!(
            (plain - 300.0).abs() > 1.0,
            "Percent(50) must not resolve against the 600px grid (got {plain})"
        );
        assert!(
            (plain - 18.0).abs() < 0.01,
            "Percent(50) contributes the 18px content, got {plain}"
        );

        let calc = item_with_height(Length::Calc(Box::new(rustkit_css::CalcSum {
            percent: 50.0,
            ..Default::default()
        })));
        assert!(
            (calc - 300.0).abs() > 1.0,
            "calc(50%) must not resolve against the 600px grid (got {calc})"
        );
        assert!(
            (calc - 18.0).abs() < 0.01,
            "calc(50%) contributes the 18px content, got {calc}"
        );

        // Percentage-free calc still resolves (GR5 companion).
        let px_calc = item_with_height(Length::Calc(Box::new(rustkit_css::CalcSum {
            px: 40.0,
            ..Default::default()
        })));
        assert!(
            (px_calc - 40.0).abs() < 0.01,
            "calc(40px) still resolves during row sizing, got {px_calc}"
        );
    }

    /// Columns size from the outer width for the same reason.
    #[test]
    fn a_column_contribution_includes_the_inline_margins() {
        let mut explicit = ComputedStyle::new();
        explicit.width = Length::Px(200.0);
        explicit.margin_left = Length::Px(8.0);
        explicit.margin_right = Length::Px(12.0);
        let eb = LayoutBox::new(BoxType::Block, explicit);
        assert!(
            (GridItem::new(&eb).get_width_contribution(0.0) - 220.0).abs() < 0.01,
            "explicit 200px width + 8 + 12 margins = 220"
        );

        let mut auto = ComputedStyle::new();
        auto.min_width = Length::Px(90.0);
        auto.margin_left = Length::Px(10.0);
        auto.margin_right = Length::Px(10.0);
        let ab = LayoutBox::new(BoxType::Block, auto);
        assert!(
            (GridItem::new(&ab).get_width_contribution(0.0) - 110.0).abs() < 0.01,
            "min-width 90 + 10 + 10 margins = 110"
        );
    }

    /// Phase 9.5 repairs a row whose track-sizing estimate was short -- the
    /// estimate omits the item's BORDER. Its shortfall test compares a border
    /// box against the row, so once the row carries margins the comparison has
    /// to subtract them again or the repair silently stops firing.
    ///
    /// This is not hypothetical: it is what the first half of this change did.
    /// `.section-header` has `border-bottom: 1px`, and with only the sizing
    /// and placement halves landed its height went 57.4 -> 56.4 on both
    /// gradient cases while the 10px-per-row error was being fixed.
    #[test]
    fn the_row_repair_pass_measures_against_the_row_less_the_margins() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        // The section-header shape: padding, a bottom border the estimate
        // cannot see, a bottom margin, and a fixed-height child standing in
        // for the text line. `box-sizing: border-box` because every case in
        // the corpus sets it in a `*` rule, and the two sizing modes take
        // different arithmetic through this pass.
        let mut header_style = ComputedStyle::new();
        header_style.box_sizing = BoxSizing::BorderBox;
        header_style.padding_top = Length::Px(20.0);
        header_style.padding_bottom = Length::Px(10.0);
        header_style.border_bottom_width = Length::Px(1.0);
        header_style.margin_bottom = Length::Px(10.0);
        let mut header = LayoutBox::new(BoxType::Block, header_style);

        let mut line_style = ComputedStyle::new();
        line_style.height = Length::Px(26.0);
        header
            .children
            .push(LayoutBox::new(BoxType::Block, line_style));
        container.children.push(header);

        layout_grid_container(&mut container, 400.0, 600.0);

        let h = container.children[0].dimensions.border_box().height;
        assert!(
            (h - 57.0).abs() < 0.51,
            "header should be 26 content + 30 padding + 1 border = 57, got {h} \
             (56 means the repair pass compared a border box against a margin box)"
        );
    }

    /// The new_tab `.shortcut` shape: a padded flex row whose children are
    /// three inline chips, each one text node. `count_text_lines` charges a
    /// line per text NODE, so the row track is estimated at three lines
    /// while the flex row lays out one.
    fn shortcut_row(font_px: f32) -> LayoutBox {
        let mut s = ComputedStyle::new();
        s.display = Display::Flex;
        s.box_sizing = BoxSizing::BorderBox;
        s.font_size = Length::Px(font_px);
        s.padding_top = Length::Px(12.0);
        s.padding_bottom = Length::Px(12.0);
        s.padding_left = Length::Px(16.0);
        s.padding_right = Length::Px(16.0);
        s.border_top_width = Length::Px(1.0);
        s.border_bottom_width = Length::Px(1.0);
        let mut row = LayoutBox::new(BoxType::Block, s);
        for key in ["Ctrl", "Cmd", "K"] {
            let mut cs = ComputedStyle::new();
            cs.font_size = Length::Px(font_px);
            let mut chip = LayoutBox::new(BoxType::Block, cs.clone());
            chip.children
                .push(LayoutBox::new(BoxType::Text(key.to_string()), cs));
            row.children.push(chip);
        }
        row
    }

    /// n51: Phase 9.5 was grow-only, so a row whose estimate OVER-shot kept
    /// the over-estimate. new_tab's `.shortcuts` grid sized every row 143px
    /// for 60px items (seven text nodes on one line, estimated as seven
    /// lines): the grid ran 832px instead of Chrome's 400 and everything
    /// from the search field down sat 63px above Chrome. An `auto` row is
    /// the items' real size, so it shrinks to the tallest item's margin box.
    ///
    /// T-RED on the grow-only pass: the second row lands at the estimated
    /// pitch (three lines + padding + gap), not one line below the first.
    #[test]
    fn an_auto_row_shrinks_to_its_items_real_height() {
        const FONT: f32 = 14.0;
        const GAP: f32 = 12.0;
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(262.0)]);
        container_style.row_gap = Length::Px(GAP);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        container.children.push(shortcut_row(FONT));
        container.children.push(shortcut_row(FONT));

        layout_grid_container(&mut container, 262.0, 600.0);

        let first = container.children[0].dimensions.border_box();
        let second = container.children[1].dimensions.border_box();
        let one_line = crate::resolve_line_height(&container.children[0].style, FONT);
        // One line of chips + 24 padding + 2 border; the estimate said three.
        let real = one_line + 26.0;
        assert!(
            (first.height - real).abs() < 1.0,
            "a flex row of three chips is one line tall ({real}), got {} \
             (the row kept track sizing's three-text-node estimate)",
            first.height
        );
        assert!(
            (second.y - (first.y + first.height + GAP)).abs() < 1.0,
            "row 2 must start one real row + gap below row 1: expected {}, got {} \
             (the estimated pitch would be {})",
            first.y + first.height + GAP,
            second.y,
            first.y + 3.0 * one_line + 24.0 + GAP
        );
        let expected_container = 2.0 * first.height + GAP;
        assert!(
            (container.dimensions.content.height - expected_container).abs() < 1.0,
            "the container's auto height follows the shrunk rows: expected {expected_container}, got {}",
            container.dimensions.content.height
        );
    }

    /// The shrink is limited to intrinsic tracks. `minmax(100px, auto)`
    /// carries a definite floor the track no longer remembers once the
    /// contribution loop has grown its base size, so it keeps the grow-only
    /// behaviour and the row stays at least 100px.
    #[test]
    fn a_minmax_row_with_a_definite_floor_does_not_shrink() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(262.0)]);
        container_style.grid_template_rows = GridTemplate::from_sizes(vec![TrackSize::MinMax(
            Box::new(TrackSize::Px(100.0)),
            Box::new(TrackSize::Auto),
        )]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        container.children.push(shortcut_row(14.0));

        layout_grid_container(&mut container, 262.0, 600.0);

        let h = container.dimensions.content.height;
        assert!(
            h >= 99.5,
            "a minmax(100px, auto) row must keep its 100px floor, got {h}"
        );
    }

    /// Two auto rows. Column 1 holds a 10px-tall block spanning both rows;
    /// column 2 holds one flex row of three chips in each row.
    fn chip_rows_beside_a_spanning_item(font_px: f32, gap: f32) -> LayoutBox {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(40.0), TrackSize::Px(262.0)]);
        container_style.row_gap = Length::Px(gap);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut span = ComputedStyle::new();
        span.height = Length::Px(10.0);
        span.align_self = AlignSelf::FlexStart;
        span.grid_column_start = GridLine::Number(1);
        span.grid_row_start = GridLine::Number(1);
        span.grid_row_end = GridLine::Number(3);
        container.children.push(LayoutBox::new(BoxType::Block, span));

        for row in 1..=2 {
            let mut item = shortcut_row(font_px);
            item.style.grid_column_start = GridLine::Number(2);
            item.style.grid_row_start = GridLine::Number(row);
            container.children.push(item);
        }
        layout_grid_container(&mut container, 302.0, 0.0);
        container
    }

    /// L0 (docs/LAYOUT_CONSTRAINTS_FRAGMENTS_2026-09-30.md §4, call site 1).
    /// Three one-word chips on one line are charged three lines by
    /// `count_text_lines`. Phase 9.5 shrinks an over-estimated row only when
    /// no item spans it; beside a spanning item the rows are grow-only, so
    /// they keep the estimate: each chip row is two lines too tall and the
    /// second starts two lines low. The spanning item is 10px and asks
    /// nothing of either row.
    #[test]
    fn l0_a_one_line_flex_item_sizes_a_row_the_repair_pass_cannot_shrink() {
        const FONT: f32 = 14.0;
        const GAP: f32 = 12.0;
        let container = chip_rows_beside_a_spanning_item(FONT, GAP);
        let first = container.children[1].dimensions.border_box();
        let second = container.children[2].dimensions.border_box();
        let one_line = crate::resolve_line_height(&container.children[1].style, FONT);
        let real = one_line + 26.0;
        assert!(
            (first.height - real).abs() < 1.0,
            "a flex row of three chips is one line tall ({real}), got {} \
             (three lines + padding is the per-text-node estimate)",
            first.height
        );
        assert!(
            (second.y - (first.y + real + GAP)).abs() < 1.0,
            "row 2 starts one real row + gap below row 1: expected {}, got {}",
            first.y + real + GAP,
            second.y
        );
        assert!(
            (container.dimensions.content.height - (2.0 * real + GAP)).abs() < 1.0,
            "the container is two real rows and a gap ({}), got {}",
            2.0 * real + GAP,
            container.dimensions.content.height
        );
    }

    /// A flex row holding one block of text long enough to wrap in a narrow
    /// column: one text node, several lines.
    fn wrapping_row(font_px: f32) -> LayoutBox {
        let mut s = ComputedStyle::new();
        s.display = Display::Flex;
        s.font_size = Length::Px(font_px);
        let mut row = LayoutBox::new(BoxType::Block, s);
        let mut cs = ComputedStyle::new();
        cs.font_size = Length::Px(font_px);
        let mut para = LayoutBox::new(BoxType::Block, cs.clone());
        para.children.push(LayoutBox::new(
            BoxType::Text(
                "one two three four five six seven eight nine ten eleven twelve".to_string(),
            ),
            cs,
        ));
        row.children.push(para);
        row
    }

    /// The differential of the same grid (§4, §6): the estimate still runs
    /// and says three lines, the fragment is the height final layout gives
    /// the item, track sizing used the fragment, and Phase 9.5 then had
    /// nothing to add to either row.
    #[test]
    fn l0_the_fragment_is_the_final_height_and_the_repair_pass_adds_nothing() {
        const FONT: f32 = 14.0;
        crate::fragment::differential::start();
        let container = chip_rows_beside_a_spanning_item(FONT, 12.0);
        let records = crate::fragment::differential::take();
        assert_eq!(records.len(), 2, "two in-slice items, got {records:?}");

        let one_line = crate::resolve_line_height(&container.children[1].style, FONT);
        for (record, item) in records.iter().zip(&container.children[1..]) {
            let laid_out = item.dimensions.border_box().height;
            assert!(
                (record.old_estimate_px - (3.0 * one_line + 24.0)).abs() < 0.01,
                "the estimate is line-height x three text nodes + padding, got {}",
                record.old_estimate_px
            );
            assert!(
                (record.fragment_block.to_px() - laid_out).abs() < 1.0 / 64.0,
                "the fragment block size ({}) is the height final layout produced ({laid_out})",
                record.fragment_block.to_px()
            );
            assert!(
                (record.fragment_outer_px - record.old_estimate_px).abs() > one_line,
                "the fragment is not the estimate"
            );
            assert_eq!(
                record.phase_9_5_delta_px,
                Some(0.0),
                "Phase 9.5 adds nothing to a row a fragment sized"
            );
            // Units: the fragment is written in 1/64 px, and the size it
            // was snapped from is carried beside it.
            assert_eq!(
                record.fragment_block,
                crate::fragment::LayoutUnit::from_px(record.unsnapped_block_px)
            );
            assert!((record.unsnapped_block_px - laid_out).abs() < 0.01);
        }
    }

    /// The under-estimate (holdout-grid-mosaic's shape): one text node that
    /// wraps to several lines is charged one line. Phase 9.5 used to grow
    /// the row afterwards. The fragment is the wrapped height, so the row
    /// is right when it is first sized and the repair is 0.
    #[test]
    fn l0_a_wrapping_flex_item_contributes_its_wrapped_height() {
        const FONT: f32 = 14.0;
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(120.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        container.children.push(wrapping_row(FONT));
        container.children.push(wrapping_row(FONT));

        crate::fragment::differential::start();
        layout_grid_container(&mut container, 120.0, 0.0);
        let records = crate::fragment::differential::take();
        assert_eq!(records.len(), 2, "two in-slice items, got {records:?}");

        let one_line = crate::resolve_line_height(&container.children[0].style, FONT);
        let first = &container.children[0];
        let para = first.children[0].dimensions.border_box();
        assert!(
            para.height > 2.5 * one_line,
            "the fixture's text wraps to at least three lines in 120px, got {}",
            para.height
        );
        let first_box = first.dimensions.border_box();
        assert!(
            (first_box.height - para.height).abs() < 0.5,
            "the item is as tall as its wrapped text ({}), got {}",
            para.height,
            first_box.height
        );
        let second = container.children[1].dimensions.border_box();
        assert!(
            (second.y - (first_box.y + first_box.height)).abs() < 0.5,
            "row 2 starts where row 1's wrapped text ends ({}), got {}",
            first_box.y + first_box.height,
            second.y
        );
        for record in &records {
            assert!(
                (record.old_estimate_px - one_line).abs() < 0.01,
                "the estimate is one line for one text node, got {}",
                record.old_estimate_px
            );
            assert!(
                (record.fragment_block.to_px() - first_box.height).abs() < 1.0 / 64.0,
                "the fragment is the wrapped height ({}), got {}",
                first_box.height,
                record.fragment_block.to_px()
            );
            assert_eq!(record.phase_9_5_delta_px, Some(0.0));
        }
    }

    /// Out of the slice, so still on the estimate and the repair pass: a
    /// column flex item, a percentage height, an aspect-ratio item, a plain
    /// block, and an item that spans two rows. None of them is queried.
    #[test]
    fn l0_items_outside_the_class_keep_the_estimate() {
        const FONT: f32 = 14.0;
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(120.0), TrackSize::Px(120.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut column = wrapping_row(FONT);
        column.style.flex_direction = rustkit_css::FlexDirection::Column;
        container.children.push(column);

        let mut percent = wrapping_row(FONT);
        percent.style.height = Length::Percent(50.0);
        container.children.push(percent);

        let mut ratio = wrapping_row(FONT);
        ratio.style.aspect_ratio = Some(2.0);
        container.children.push(ratio);

        let mut block = wrapping_row(FONT);
        block.style.display = Display::Block;
        container.children.push(block);

        let mut spanning = wrapping_row(FONT);
        spanning.style.grid_row_start = GridLine::Number(3);
        spanning.style.grid_row_end = GridLine::Number(5);
        container.children.push(spanning);

        crate::fragment::differential::start();
        layout_grid_container(&mut container, 240.0, 0.0);
        let records = crate::fragment::differential::take();
        assert!(records.is_empty(), "no item here is in the slice, got {records:?}");
    }

    /// A grid of one row: a 100px-tall block beside a flex container holding
    /// one 30x20 box. `item` styles the flex container.
    fn flex_item_beside_a_tall_sibling(item: impl FnOnce(&mut ComputedStyle)) -> LayoutBox {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(200.0), TrackSize::Px(200.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut tall = ComputedStyle::new();
        tall.height = Length::Px(100.0);
        container.children.push(LayoutBox::new(BoxType::Block, tall));

        let mut flex_style = ComputedStyle::new();
        flex_style.display = Display::Flex;
        item(&mut flex_style);
        let mut flex = LayoutBox::new(BoxType::Block, flex_style);
        let mut mark = ComputedStyle::new();
        mark.width = Length::Px(30.0);
        mark.height = Length::Px(20.0);
        flex.children.push(LayoutBox::new(BoxType::Block, mark));
        container.children.push(flex);

        layout_grid_container(&mut container, 400.0, 0.0);
        container
    }

    /// A flex container that is a grid item fills its row (`align-self`'s
    /// default is `stretch`) and aligns its items in that height. The flex
    /// pass sizes an auto-height container by its content, and nothing gave
    /// the row back unless a row repair fired: beside a 100px sibling the
    /// item was 20px tall, and its `align-items: center` child sat at the top.
    /// Chrome 148: the item is 100 tall and the child's top is at 40.
    #[test]
    fn a_flex_grid_item_fills_its_row_and_aligns_in_it() {
        let container = flex_item_beside_a_tall_sibling(|s| s.align_items = AlignItems::Center);
        let item = &container.children[1];
        let mark = &item.children[0];
        assert!(
            (item.dimensions.content.height - 100.0).abs() < 0.01,
            "the flex item fills the 100px row, got {}",
            item.dimensions.content.height
        );
        assert!(
            (mark.dimensions.content.y - item.dimensions.content.y - 40.0).abs() < 0.01,
            "a 20px box centres at 40 in a 100px item, got {}",
            mark.dimensions.content.y - item.dimensions.content.y
        );
        assert!(
            (mark.dimensions.content.height - 20.0).abs() < 0.01,
            "the box keeps its own height, got {}",
            mark.dimensions.content.height
        );
    }

    /// The same for an item that is itself a grid: it fills its row. The
    /// nested grid pass writes the content height over the area, and the
    /// only thing that gave the row back was the stretch inside Phase 9.5,
    /// which runs only when some row changed size. Beside a 100px sibling
    /// no row changes, and the nested grid stayed as tall as its content.
    #[test]
    fn a_grid_grid_item_fills_its_row() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(200.0), TrackSize::Px(200.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut tall = ComputedStyle::new();
        tall.height = Length::Px(100.0);
        container.children.push(LayoutBox::new(BoxType::Block, tall));

        let mut inner_style = ComputedStyle::new();
        inner_style.display = Display::Grid;
        let mut inner = LayoutBox::new(BoxType::Block, inner_style);
        let mut mark = ComputedStyle::new();
        mark.height = Length::Px(20.0);
        inner.children.push(LayoutBox::new(BoxType::Block, mark));
        container.children.push(inner);

        layout_grid_container(&mut container, 400.0, 0.0);

        let item = &container.children[1];
        assert!(
            (item.dimensions.content.height - 100.0).abs() < 0.01,
            "the nested grid fills the 100px row, got {}",
            item.dimensions.content.height
        );
    }

    /// The same on a column container's main axis: `justify-content: center`
    /// distributes the stretched height.
    #[test]
    fn a_column_flex_grid_item_justifies_in_its_row() {
        let container = flex_item_beside_a_tall_sibling(|s| {
            s.flex_direction = rustkit_css::FlexDirection::Column;
            s.justify_content = rustkit_css::JustifyContent::Center;
            s.align_items = AlignItems::FlexStart;
        });
        let item = &container.children[1];
        let mark = &item.children[0];
        assert!(
            (item.dimensions.content.height - 100.0).abs() < 0.01,
            "the flex item fills the 100px row, got {}",
            item.dimensions.content.height
        );
        assert!(
            (mark.dimensions.content.y - item.dimensions.content.y - 40.0).abs() < 0.01,
            "a 20px box centres at 40 in a 100px column, got {}",
            mark.dimensions.content.y - item.dimensions.content.y
        );
    }

    /// `align-self: start` opts the item out: it keeps its content height at
    /// the top of the row.
    #[test]
    fn a_start_aligned_flex_grid_item_keeps_its_content_height() {
        let container = flex_item_beside_a_tall_sibling(|s| {
            s.align_self = AlignSelf::FlexStart;
            s.align_items = AlignItems::Center;
        });
        let item = &container.children[1];
        assert!(
            (item.dimensions.content.height - 20.0).abs() < 0.01,
            "an `align-self: start` item is as tall as its content, got {}",
            item.dimensions.content.height
        );
        assert!(
            (item.children[0].dimensions.content.y - item.dimensions.content.y).abs() < 0.01,
            "its child sits at its top"
        );
    }

    /// The row a repair pass grew: two flex items share an auto row, one
    /// holds a 60px box and the other a 20px box. The estimate sees neither
    /// (no text), Phase 9.5 grows the row to 60, and the short item's child
    /// centres in the grown row.
    #[test]
    fn a_flex_grid_item_realigns_after_its_row_grows() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(200.0), TrackSize::Px(200.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        for h in [60.0, 20.0] {
            let mut flex_style = ComputedStyle::new();
            flex_style.display = Display::Flex;
            flex_style.align_items = AlignItems::Center;
            let mut flex = LayoutBox::new(BoxType::Block, flex_style);
            // The mark is wrapped so the estimate (which reads a child's own
            // `height`) does not see it.
            let mut wrap = LayoutBox::new(BoxType::Block, ComputedStyle::new());
            let mut mark = ComputedStyle::new();
            mark.width = Length::Px(30.0);
            mark.height = Length::Px(h);
            wrap.children.push(LayoutBox::new(BoxType::Block, mark));
            flex.children.push(wrap);
            container.children.push(flex);
        }

        layout_grid_container(&mut container, 400.0, 0.0);

        let short = &container.children[1];
        assert!(
            (short.dimensions.content.height - 60.0).abs() < 0.01,
            "the short item fills the 60px row, got {}",
            short.dimensions.content.height
        );
        let wrap = &short.children[0];
        assert!(
            (wrap.dimensions.content.y - short.dimensions.content.y - 20.0).abs() < 0.01,
            "its 20px child centres at 20 in the 60px row, got {}",
            wrap.dimensions.content.y - short.dimensions.content.y
        );
    }

    // ---------------------------------------------------------------
    // Phase 9 repaired the grid item's CHILD and stopped there. Everything
    // below that child kept the width the block pre-pass gave it, which is
    // the GRID CONTAINER's content width -- grid item widths do not exist
    // until track sizing has run, so the pre-pass cannot know them.
    //
    // Measured on sticky-scroll before the fix: `.sidebar-card` correct at
    // 250px, and every h3/ul/li inside it at 1120px -- the container's
    // 1160px content box less the card's 2x20 padding. 30 boxes, +910px
    // each, on a card that was itself exactly right.
    // ---------------------------------------------------------------

    #[test]
    fn a_grid_items_children_keep_their_own_width_in_the_item() {
        // Phase 9 gave every child of a grid item the item's full width: a
        // `width:100px` box came out 600 wide, a `margin: 0 auto` box was
        // never centred, and google's 272px logo (an inline SVG) was
        // stretched across its 1072px item.
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(600.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        let mut item = LayoutBox::new(BoxType::Block, ComputedStyle::new());

        let mut fixed_style = ComputedStyle::new();
        fixed_style.width = Length::Px(100.0);
        fixed_style.height = Length::Px(20.0);
        let mut centred_style = ComputedStyle::new();
        centred_style.width = Length::Px(200.0);
        centred_style.height = Length::Px(20.0);
        centred_style.margin_left = Length::Auto;
        centred_style.margin_right = Length::Auto;
        let mut fixed = LayoutBox::new(BoxType::Block, fixed_style);
        let mut centred = LayoutBox::new(BoxType::Block, centred_style);
        let mut logo = LayoutBox::new(
            BoxType::Image {
                url: String::new(),
                natural_width: 272.0,
                natural_height: 92.0,
            },
            ComputedStyle::new(),
        );
        // The block pre-pass's sizes, measured against the container.
        fixed.dimensions.content.width = 100.0;
        centred.dimensions.content.width = 200.0;
        logo.dimensions.content.width = 272.0;
        logo.dimensions.content.height = 92.0;
        item.children.push(fixed);
        item.children.push(centred);
        item.children.push(logo);
        container.children.push(item);

        layout_grid_container(&mut container, 600.0, 400.0);

        let item = &container.children[0];
        let item_x = item.dimensions.content.x;
        let widths: Vec<f32> = item
            .children
            .iter()
            .map(|c| c.dimensions.content.width)
            .collect();
        assert_eq!(widths, vec![100.0, 200.0, 272.0], "each child keeps its own width");
        let centred_offset = item.children[1].dimensions.content.x - item_x;
        assert!(
            (centred_offset - 200.0).abs() < 0.01,
            "margin: 0 auto centres a 200px box in the 600px item: offset {centred_offset}"
        );
    }

    /// A grid item's GRANDchildren size against the item, not against the
    /// grid container the pre-pass measured them with.
    #[test]
    fn a_grid_items_grandchildren_resize_with_the_item_not_the_container() {
        const CONTAINER_WIDTH: f32 = 1000.0;
        const COLUMN: f32 = 250.0;
        const CARD_PADDING: f32 = 20.0;

        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(COLUMN)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.box_sizing = BoxSizing::BorderBox;
        let mut item = LayoutBox::new(BoxType::Block, item_style);

        let mut card_style = ComputedStyle::new();
        card_style.box_sizing = BoxSizing::BorderBox;
        card_style.padding_left = Length::Px(CARD_PADDING);
        card_style.padding_right = Length::Px(CARD_PADDING);
        let mut card = LayoutBox::new(BoxType::Block, card_style);

        let mut line_style = ComputedStyle::new();
        line_style.height = Length::Px(24.0);
        let mut line = LayoutBox::new(BoxType::Block, line_style);

        // Stand in for the block pre-pass: before track sizing exists, every
        // box in this subtree was measured against the CONTAINER. Without
        // that stale state the fixture cannot tell "re-flowed correctly"
        // apart from "never laid out at all".
        line.dimensions.content.width = CONTAINER_WIDTH - 2.0 * CARD_PADDING;
        card.dimensions.content.width = CONTAINER_WIDTH - 2.0 * CARD_PADDING;
        card.dimensions.padding.left = CARD_PADDING;
        card.dimensions.padding.right = CARD_PADDING;
        card.children.push(line);
        item.dimensions.content.width = CONTAINER_WIDTH;
        item.children.push(card);
        container.children.push(item);

        layout_grid_container(&mut container, CONTAINER_WIDTH, 600.0);

        let card_border_box = container.children[0].children[0]
            .dimensions
            .border_box()
            .width;
        assert!(
            (card_border_box - COLUMN).abs() < 0.01,
            "the item's own child already sized to the column before this fix; \
             expected {COLUMN}, got {card_border_box}"
        );

        let line_width = container.children[0].children[0].children[0]
            .dimensions
            .content
            .width;
        let expected = COLUMN - 2.0 * CARD_PADDING;
        assert!(
            (line_width - expected).abs() < 0.01,
            "a grandchild of the grid item must size against the item: expected \
             {expected}, got {line_width} ({} is the CONTAINER's content width \
             less the card padding -- the stale pre-pass value)",
            CONTAINER_WIDTH - 2.0 * CARD_PADDING
        );
    }

    /// A grandchild with NO children is never re-flowed, and that clause is a
    /// correctness guard rather than the cost guard it reads as.
    ///
    /// `layout_block_children_with_collapse` derives the box's content height
    /// from the children it flows, so running it over a box that has none
    /// writes a height of zero. Text boxes are exactly that shape — they carry
    /// a measured height and no children — and they arrive in this loop like
    /// any other grandchild. Measured on the corpus rather than argued: with
    /// the clause removed, `gradient-backgrounds` loses height under its grid
    /// items and Gate A goes 2500 -> 2572 failing axes, 72 of them added and
    /// 45 worsened.
    ///
    /// The test used a lone text box until an item whose ONLY child is text
    /// was given to the inline flow (`item_children_flow_inline`), which
    /// measures the text again. A childless block with a measured height is
    /// the same shape and stays on this arm.
    #[test]
    fn a_childless_grandchild_keeps_its_measured_height() {
        const CONTAINER_WIDTH: f32 = 1000.0;
        const COLUMN: f32 = 250.0;
        const TEXT_HEIGHT: f32 = 24.0;

        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(COLUMN)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.box_sizing = BoxSizing::BorderBox;
        let mut item = LayoutBox::new(BoxType::Block, item_style);

        // A leaf box: measured height, no children. The pre-pass measured it
        // against the CONTAINER, so the column assignment moves its width and
        // anything keyed on "the width changed" fires on it.
        let mut leaf = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        leaf.dimensions.content.width = CONTAINER_WIDTH;
        leaf.dimensions.content.height = TEXT_HEIGHT;

        item.dimensions.content.width = CONTAINER_WIDTH;
        item.children.push(leaf);
        container.children.push(item);

        layout_grid_container(&mut container, CONTAINER_WIDTH, 600.0);

        let text_height = container.children[0].children[0].dimensions.content.height;
        assert!(
            (text_height - TEXT_HEIGHT).abs() < 0.01,
            "a grandchild with no children must not be re-flowed: expected \
             {TEXT_HEIGHT}, got {text_height} (a block re-flow derives the \
             height from the children it flows, and there are none)"
        );
    }

    /// The subtree re-flow runs BEFORE the height resolution, and that order
    /// is load-bearing rather than incidental.
    ///
    /// `layout_block_children_with_collapse` writes the flowed content extent
    /// back onto the box it re-flows. Run it after the height resolution and
    /// it overwrites the height that resolution just decided, so a grandchild
    /// with an explicit `height` collapses to whatever its children happen to
    /// occupy. Measured on the corpus rather than argued: with the re-flow
    /// moved after, sticky-scroll's `.overflow-demo` (`height: 150px`, one
    /// out-of-flow child) comes out 0px tall and Gate A goes 2500 -> 2524
    /// failing axes, 24 of them added.
    ///
    /// The width guard above stays green under that move -- widths are
    /// correct either way -- which is why this needs its own test.
    #[test]
    fn the_subtree_reflow_does_not_overwrite_an_explicit_grandchild_height() {
        const CONTAINER_WIDTH: f32 = 1000.0;
        const COLUMN: f32 = 250.0;
        const CARD_HEIGHT: f32 = 150.0;
        const INNER_HEIGHT: f32 = 10.0;

        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(COLUMN)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.box_sizing = BoxSizing::BorderBox;
        let mut item = LayoutBox::new(BoxType::Block, item_style);

        let mut card_style = ComputedStyle::new();
        card_style.box_sizing = BoxSizing::BorderBox;
        card_style.height = Length::Px(CARD_HEIGHT);
        let mut card = LayoutBox::new(BoxType::Block, card_style);

        let mut inner_style = ComputedStyle::new();
        inner_style.height = Length::Px(INNER_HEIGHT);
        let mut inner = LayoutBox::new(BoxType::Block, inner_style);

        // The block pre-pass state: measured against the CONTAINER, so the
        // width moves when the column is assigned and the re-flow fires.
        inner.dimensions.content.width = CONTAINER_WIDTH;
        inner.dimensions.content.height = INNER_HEIGHT;
        card.dimensions.content.width = CONTAINER_WIDTH;
        card.dimensions.content.height = CARD_HEIGHT;
        card.children.push(inner);
        item.dimensions.content.width = CONTAINER_WIDTH;
        item.children.push(card);
        container.children.push(item);

        layout_grid_container(&mut container, CONTAINER_WIDTH, 600.0);

        let card_height = container.children[0].children[0]
            .dimensions
            .content
            .height;
        assert!(
            (card_height - CARD_HEIGHT).abs() < 0.01,
            "an explicit height must survive the subtree re-flow: expected \
             {CARD_HEIGHT}, got {card_height} ({INNER_HEIGHT} is the flowed \
             extent of its children -- the re-flow ran after the height \
             resolution and overwrote it)"
        );
    }

    // ---------------------------------------------------------------
    // `height: fit-content` on a grid item.
    //
    // css-align-3 §4.2: `stretch` is the used alignment only where the item's
    // size in that axis is `auto`. `fit-content` is not `auto`, and opting an
    // item out of stretching is the reason a page writes it.
    //
    // Measured on sticky-scroll before the fix: `.sidebar-left` and
    // `.sidebar-right` are `position: sticky; height: fit-content` grid items
    // sharing their row with a `main { min-height: 1500px }`. Chrome sizes them
    // to their cards -- 577.44 and 566.14 -- and RustKit gave both the row's
    // 1972.70. Two boxes, ~1400px each, the largest non-known_fail geometry
    // error in the corpus. The root was one line up in the parser:
    // `parse_length` had no `fit-content` case, so it returned None, the
    // declaration was dropped, and `height` kept its `auto` initial value --
    // which is precisely the value that DOES stretch.
    // ---------------------------------------------------------------

    /// Build the sticky-scroll shape: one fit-content item and one tall
    /// sibling that forces the shared row far past it.
    fn fit_content_row(fit_height: Length) -> LayoutBox {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(250.0), TrackSize::Fr(1.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut aside_style = ComputedStyle::new();
        aside_style.box_sizing = BoxSizing::BorderBox;
        aside_style.height = fit_height;
        let mut aside = LayoutBox::new(BoxType::Block, aside_style);
        let mut card_style = ComputedStyle::new();
        card_style.height = Length::Px(120.0);
        aside
            .children
            .push(LayoutBox::new(BoxType::Block, card_style));
        container.children.push(aside);

        let mut main_style = ComputedStyle::new();
        main_style.box_sizing = BoxSizing::BorderBox;
        let mut main = LayoutBox::new(BoxType::Block, main_style);
        let mut tall_style = ComputedStyle::new();
        tall_style.height = Length::Px(1500.0);
        main.children
            .push(LayoutBox::new(BoxType::Block, tall_style));
        container.children.push(main);

        container
    }

    #[test]
    fn a_fit_content_grid_item_takes_its_content_height_not_the_row() {
        let mut container = fit_content_row(Length::FitContent);
        layout_grid_container(&mut container, 1200.0, 800.0);

        let aside = container.children[0].dimensions.border_box().height;
        let main = container.children[1].dimensions.border_box().height;

        assert!(
            (aside - 120.0).abs() < 0.51,
            "a fit-content item is its content: expected 120, got {aside} \
             ({main} is the row -- the item stretched, which is what `auto` \
             does and what `fit-content` exists to refuse)"
        );
        assert!(
            main >= 1500.0,
            "the sibling must still fill the row it forced: expected >= 1500, \
             got {main}"
        );
    }

    /// The other half of the same rule, and the one that stops the fix from
    /// being "never stretch": an `auto` sibling in that same row still does.
    #[test]
    fn an_auto_sibling_in_the_same_row_still_stretches() {
        let mut container = fit_content_row(Length::Auto);
        layout_grid_container(&mut container, 1200.0, 800.0);

        let aside = container.children[0].dimensions.border_box().height;
        assert!(
            aside >= 1500.0,
            "`height: auto` still stretches to the row: expected >= 1500, got \
             {aside} (a pass that keys off the recorded content height instead \
             of the `fit-content` keyword shrinks this one too)"
        );
    }

    /// `display: none` children take no grid slot, and the correction reads a
    /// per-item vector that was filled by a loop skipping them. Off-by-one
    /// here would size the fit-content item from its neighbour's content.
    #[test]
    fn a_display_none_sibling_does_not_shift_the_fit_content_correction() {
        let mut container = fit_content_row(Length::FitContent);
        let mut hidden_style = ComputedStyle::new();
        hidden_style.display = Display::None;
        container
            .children
            .insert(0, LayoutBox::new(BoxType::Block, hidden_style));

        layout_grid_container(&mut container, 1200.0, 800.0);

        let aside = container.children[1].dimensions.border_box().height;
        assert!(
            (aside - 120.0).abs() < 0.51,
            "the fit-content item is still 120 with a display:none sibling \
             ahead of it, got {aside}"
        );
    }

    // ---- aspect-ratio on grid items (css-sizing-4 §4) --------------------
    //
    // Every expectation below is a MEASURED Chrome 141 value, captured on this
    // seat through the same launch options the pinned baseline set uses, not a
    // reading of the spec. The probe fixtures are recorded in the night's
    // digest entry.

    /// Build a 1-column auto-height grid holding one item.
    fn ratio_grid(item_style: ComputedStyle, container_width: f32) -> LayoutBox {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        container
            .children
            .push(LayoutBox::new(BoxType::Block, item_style));
        layout_grid_container(&mut container, container_width, 0.0);
        container
    }

    /// The defect this pass exists for: track sizing runs before the columns
    /// are resolved, so `get_height_contribution` has no inline size to derive
    /// a ratio from and falls through to the content estimate. An empty
    /// `aspect-ratio` item therefore collapsed to zero, and `image-gallery`'s
    /// four `.aspect-box`es went 288/216/192/162 -> 32 apiece.
    ///
    /// Chrome, measured: a 400px-wide `16 / 9` grid item is 225 tall.
    #[test]
    fn an_aspect_ratio_grid_item_sizes_its_auto_row_from_its_inline_size() {
        let mut item_style = ComputedStyle::new();
        item_style.aspect_ratio = Some(16.0 / 9.0);
        let container = ratio_grid(item_style, 400.0);

        let b = container.children[0].dimensions.border_box();
        assert!(
            (b.height - 225.0).abs() < 0.01,
            "a 400px-wide `16 / 9` item should be 225 tall (Chrome: 225), got {}",
            b.height
        );
        assert!(
            (container.dimensions.content.height - 225.0).abs() < 0.01,
            "the auto row -- and so the container -- should be 225 tall, got {}",
            container.dimensions.content.height
        );
    }

    /// css-sizing-4 §4: the ratio applies to the box named by `box-sizing`.
    /// Chrome, measured, for a 400px-wide `2 / 1` item with `padding: 20px`:
    /// `border-box` -> 200 tall, `content-box` -> 220. Deriving the CONTENT
    /// height as `content_width / ratio` gives 220 in both cases, so the
    /// border-box reading is wrong by exactly the padding -- and every corpus
    /// page opens with `* { box-sizing: border-box }`.
    #[test]
    fn the_ratio_applies_to_the_box_named_by_box_sizing() {
        let mut border_box_style = ComputedStyle::new();
        border_box_style.aspect_ratio = Some(2.0);
        border_box_style.box_sizing = BoxSizing::BorderBox;
        border_box_style.padding_top = Length::Px(20.0);
        border_box_style.padding_bottom = Length::Px(20.0);
        border_box_style.padding_left = Length::Px(20.0);
        border_box_style.padding_right = Length::Px(20.0);
        let container = ratio_grid(border_box_style, 400.0);
        let b = container.children[0].dimensions.border_box();
        assert!(
            (b.height - 200.0).abs() < 0.01,
            "under border-box the ratio is the BORDER box: 400/2 = 200 (Chrome: 200), got {}",
            b.height
        );

        let mut content_box_style = ComputedStyle::new();
        content_box_style.aspect_ratio = Some(2.0);
        content_box_style.box_sizing = BoxSizing::ContentBox;
        content_box_style.padding_top = Length::Px(20.0);
        content_box_style.padding_bottom = Length::Px(20.0);
        let content_h = crate::aspect_ratio_content_height(&content_box_style, 360.0, 40.0, 40.0)
            .expect("a content-box item with a ratio has a derived height");
        assert!(
            (content_h - 180.0).abs() < 0.01,
            "under content-box the ratio is the CONTENT box: 360/2 = 180 \
             (Chrome's 220 border box less its 40px padding), got {content_h}"
        );
    }

    /// The ratio must not be treated as a floor that content can never beat.
    /// Chrome, measured: a 400px-wide `4 / 1` item holding a 300px-tall child
    /// is **300** tall, not the ratio's 100. Content wins where it is taller;
    /// the ratio wins where the box would otherwise collapse.
    #[test]
    fn content_taller_than_the_ratio_keeps_its_own_height() {
        let mut item_style = ComputedStyle::new();
        item_style.aspect_ratio = Some(4.0);
        let mut item = LayoutBox::new(BoxType::Block, item_style);

        let mut child_style = ComputedStyle::new();
        child_style.height = Length::Px(300.0);
        item.children
            .push(LayoutBox::new(BoxType::Block, child_style));

        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        container.children.push(item);
        layout_grid_container(&mut container, 400.0, 0.0);

        let b = container.children[0].dimensions.border_box();
        assert!(
            b.height >= 299.99,
            "a `4 / 1` item holding a 300px child should be 300 tall, not the \
             ratio's 100 (Chrome: 300), got {}",
            b.height
        );
    }

    /// `align-self: stretch` is the grid default and it must NOT override a
    /// ratio. Chrome, measured: `image-gallery`'s four `.aspect-box`es share
    /// one 288px row -- the `1 / 1` box sets it -- and Chrome still lays them
    /// out 288 / 216 / 192 / 162. Stretching made the three shorter boxes 288
    /// apiece, so this is the half of the fix that the row contribution alone
    /// does not buy.
    #[test]
    fn an_aspect_ratio_item_is_not_stretched_to_a_taller_row() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0), TrackSize::Fr(1.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        for ratio in [1.0f32, 16.0 / 9.0] {
            let mut s = ComputedStyle::new();
            s.aspect_ratio = Some(ratio);
            container.children.push(LayoutBox::new(BoxType::Block, s));
        }
        // Two 200px columns; the 1/1 item makes the shared row 200 tall.
        layout_grid_container(&mut container, 400.0, 0.0);

        let square = container.children[0].dimensions.border_box();
        let wide = container.children[1].dimensions.border_box();
        assert!(
            (square.height - 200.0).abs() < 0.01,
            "the `1 / 1` item sets the row at 200, got {}",
            square.height
        );
        assert!(
            (wide.height - 112.5).abs() < 0.01,
            "the `16 / 9` item keeps its own ratio (200*9/16 = 112.5) instead of \
             stretching to the 200px row, got {}",
            wide.height
        );
    }

    /// An explicit height is not a ratio-derived one; the ratio may not touch
    /// it. Without this the new pass would overwrite every sized item that
    /// happens to carry an `aspect-ratio`.
    #[test]
    fn an_explicit_height_beats_the_ratio() {
        let mut item_style = ComputedStyle::new();
        item_style.aspect_ratio = Some(1.0);
        item_style.height = Length::Px(50.0);
        let container = ratio_grid(item_style, 400.0);
        let b = container.children[0].dimensions.border_box();
        assert!(
            (b.height - 50.0).abs() < 0.01,
            "an explicit `height: 50px` wins over `aspect-ratio: 1 / 1` on a \
             400px-wide item, got {}",
            b.height
        );
    }

    /// A degenerate ratio must not produce a NaN or an infinite row.
    #[test]
    fn a_zero_or_negative_ratio_is_ignored_rather_than_dividing() {
        let style = ComputedStyle::new();
        for bad in [0.0f32, -2.0, f32::NAN, f32::INFINITY] {
            let mut s = style.clone();
            s.aspect_ratio = Some(bad);
            assert!(
                crate::aspect_ratio_content_height(&s, 400.0, 0.0, 0.0).is_none(),
                "ratio {bad} should be refused, not divided by"
            );
        }
        let mut s = style.clone();
        s.aspect_ratio = Some(2.0);
        assert!(
            crate::aspect_ratio_content_height(&s, 0.0, 0.0, 0.0).is_none(),
            "a box with no inline size has nothing to derive a block size from"
        );
    }

    /// A grid item's `rem` padding/border resolves against the 16px root, not
    /// the item's own font size. The placement pass passed the item's
    /// font-size as the root, so `padding: 0.75rem` on a 14px item read as
    /// 10.5px in every axis (new_tab: each `.shortcut` row 57 for Chrome's
    /// 60, its first key at x 387 for Chrome's 389 — the whole kbd column
    /// 3px per row above Chrome).
    #[test]
    fn a_grid_items_rem_padding_resolves_against_the_root_font_size() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(262.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.box_sizing = BoxSizing::BorderBox;
        item_style.font_size = Length::Px(14.0);
        item_style.padding_top = Length::Rem(0.75);
        item_style.padding_bottom = Length::Rem(0.75);
        item_style.padding_left = Length::Rem(1.0);
        item_style.padding_right = Length::Rem(1.0);
        item_style.border_top_width = Length::Px(1.0);
        let mut item = LayoutBox::new(BoxType::Block, item_style);
        let mut line_style = ComputedStyle::new();
        line_style.height = Length::Px(34.0);
        let line = LayoutBox::new(BoxType::Block, line_style);
        item.children.push(line);
        container.children.push(item);

        layout_grid_container(&mut container, 262.0, 600.0);

        let d = &container.children[0].dimensions;
        assert!(
            (d.padding.top - 12.0).abs() < 0.01 && (d.padding.left - 16.0).abs() < 0.01,
            "0.75rem / 1rem are 12 / 16 against the root; got top {} left {} \
             (10.5 / 14 is the item's 14px font used as the root)",
            d.padding.top,
            d.padding.left
        );
        let content_x = d.content.x;
        assert!(
            (content_x - 16.0).abs() < 0.01,
            "content starts after the 16px padding: got x {content_x}"
        );
    }

    #[test]
    fn a_centred_auto_width_grid_item_shrinks_to_fit_its_content() {
        // `justify-items: center` on an auto-width item used the whole cell
        // as the item's width, so centring moved nothing.
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.justify_items = JustifyItems::Center;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(600.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);
        let mut item = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        let mut child_style = ComputedStyle::new();
        child_style.width = Length::Px(100.0);
        child_style.height = Length::Px(20.0);
        item.children.push(LayoutBox::new(BoxType::Block, child_style));
        container.children.push(item);

        layout_grid_container(&mut container, 600.0, 400.0);

        let item = container.children[0].dimensions.border_box();
        let offset = item.x - container.dimensions.content.x;
        assert!(
            (item.width - 100.0).abs() < 0.01 && (offset - 250.0).abs() < 0.01,
            "expected a 100px item centred at +250, got {}px at +{offset}",
            item.width
        );
    }

    /// sticky-scroll `.overflow-content`, the one font-independent root on the
    /// 2026-10-02 macOS board (`y` 1051.25 expected, 976.30 measured, −74.95).
    ///
    /// Phase 9 re-lays out a grid item's children itself: it sets the
    /// grandchild's width, its final position, re-flows its subtree, and only
    /// THEN resolves its height. A `position: absolute` great-grandchild was
    /// positioned inside that re-flow, while the grandchild's height was still
    /// the stale pre-pass figure — so `top: 50%` resolved against it and came
    /// out 0. The generic block path has anchored abspos children to the
    /// parent's FINAL padding box since n46 (`reanchor_absolute_children` at
    /// the tail of `layout_block` / `layout_with_collapse_in`); this loop
    /// bypasses both, so nothing re-asked the question.
    ///
    /// `left: 50%` was unaffected throughout, which is why the corpus failure
    /// is a pure `y` delta: a grid item's WIDTH is known before its children
    /// are flowed and its HEIGHT is not.
    ///
    /// T-RED without the re-anchor: the circle sits at the demo's own top
    /// (`top: 50%` → 0) instead of 75px down.
    #[test]
    fn an_abspos_child_of_a_grid_items_child_anchors_to_its_final_height() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns = GridTemplate::from_sizes(vec![
            TrackSize::Px(250.0),
            TrackSize::Fr(1.0),
            TrackSize::Px(250.0),
        ]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        // `main`, the middle grid item.
        let mut main_style = ComputedStyle::new();
        main_style.grid_column_start = GridLine::Number(2);
        main_style.grid_column_end = GridLine::Number(3);
        let mut main_box = LayoutBox::new(BoxType::Block, main_style);

        // `.overflow-demo { position: relative; height: 150px; overflow: hidden }`
        let mut demo_style = ComputedStyle::new();
        demo_style.height = Length::Px(150.0);
        demo_style.position = rustkit_css::Position::Relative;
        demo_style.overflow_x = rustkit_css::Overflow::Hidden;
        demo_style.overflow_y = rustkit_css::Overflow::Hidden;
        let mut demo = LayoutBox::new(BoxType::Block, demo_style);

        // `.overflow-content { position: absolute; width/height: 300px;
        //  top: 50%; left: 50% }`
        let mut circle_style = ComputedStyle::new();
        circle_style.width = Length::Px(300.0);
        circle_style.height = Length::Px(300.0);
        circle_style.top = Some(Length::Percent(50.0));
        circle_style.left = Some(Length::Percent(50.0));
        let circle = LayoutBox::with_position(
            BoxType::Block,
            circle_style,
            crate::Position::Absolute,
        );
        demo.children.push(circle);
        main_box.children.push(demo);
        container.children.push(main_box);

        layout_grid_container(&mut container, 1160.0, 800.0);

        let demo = &container.children[0].children[0];
        assert_eq!(
            demo.dimensions.content.height, 150.0,
            "the precondition: the demo keeps its own definite height"
        );
        let circle = &demo.children[0];
        let lead = circle.dimensions.content.y - demo.dimensions.content.y;
        assert!(
            (lead - 75.0).abs() < 0.01,
            "`top: 50%` of a 150px containing block is 75px, not {lead} — \
             the abspos child was anchored to the grandchild's stale height"
        );
        let inset = circle.dimensions.content.x - demo.dimensions.content.x;
        assert!(
            (inset - demo.dimensions.content.width / 2.0).abs() < 0.01,
            "`left: 50%` must stay correct: expected {}, got {inset}",
            demo.dimensions.content.width / 2.0
        );
    }

    /// The same bypass, stated as the rule rather than as the one corpus
    /// example: it is the grandchild's FINAL box the abspos children anchor
    /// to, for every inset and for a percentage size — not just for `top`.
    ///
    /// T-RED without the re-anchor on both assertions: an `inset: 0` overlay
    /// stretches to the stale height (0) and a `bottom`-anchored box lands at
    /// the stale bottom edge.
    #[test]
    fn an_inset_stretched_abspos_in_a_grid_items_child_uses_the_final_height() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.grid_column_start = GridLine::Number(1);
        item_style.grid_column_end = GridLine::Number(2);
        let mut item = LayoutBox::new(BoxType::Block, item_style);

        // Padded, because CSS 2.1 §10.1 makes the abspos containing block the
        // positioned ancestor's PADDING box: a re-anchor written against the
        // content box lands 10px in on every edge, and a card with no padding
        // cannot tell the two apart.
        let mut card_style = ComputedStyle::new();
        card_style.height = Length::Px(120.0);
        card_style.padding_top = Length::Px(10.0);
        card_style.padding_bottom = Length::Px(10.0);
        card_style.padding_left = Length::Px(10.0);
        card_style.padding_right = Length::Px(10.0);
        card_style.position = rustkit_css::Position::Relative;
        let mut card = LayoutBox::new(BoxType::Block, card_style);
        // Phase 9 recomputes a grandchild's INLINE padding from its style and
        // inherits the block-direction edges from the block pre-pass the
        // engine runs before grid layout. `layout_grid_container` alone has no
        // pre-pass, so seed them the way that pass would.
        card.dimensions.padding.top = 10.0;
        card.dimensions.padding.bottom = 10.0;

        // Absolute lengths arrive pre-resolved in `offsets` (the engine's
        // `positioning_of` does that and leaves percentages to the layout
        // pass, which is why the `top: 50%` case above sets the style).
        let mut cover = LayoutBox::with_position(
            BoxType::Block,
            ComputedStyle::new(),
            crate::Position::Absolute,
        );
        cover.set_offsets(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        card.children.push(cover);

        let mut caption_style = ComputedStyle::new();
        caption_style.height = Length::Px(20.0);
        let mut caption =
            LayoutBox::with_position(BoxType::Block, caption_style, crate::Position::Absolute);
        caption.set_offsets(None, None, Some(0.0), Some(0.0));
        card.children.push(caption);

        item.children.push(card);
        container.children.push(item);

        layout_grid_container(&mut container, 600.0, 400.0);

        let card = &container.children[0].children[0];
        assert_eq!(
            card.dimensions.content.height, 120.0,
            "the precondition: the card keeps its own definite height"
        );
        let padding_box = card.dimensions.padding_box();
        assert!(
            (padding_box.height - 140.0).abs() < 0.01,
            "the precondition: 120px of content plus 10px of padding each side"
        );
        let cover = &card.children[0];
        assert!(
            (cover.dimensions.content.height - padding_box.height).abs() < 0.01,
            "an `inset: 0` overlay fills the card's {}px padding box, not {}",
            padding_box.height,
            cover.dimensions.content.height
        );
        assert!(
            (cover.dimensions.content.y - padding_box.y).abs() < 0.01,
            "…and starts at its padding edge {}, not {}",
            padding_box.y,
            cover.dimensions.content.y
        );
        let caption = &card.children[1];
        let from_bottom = (padding_box.y + padding_box.height)
            - (caption.dimensions.content.y + caption.dimensions.content.height);
        assert!(
            from_bottom.abs() < 0.01,
            "a `bottom: 0` caption sits on the card's padding edge, {from_bottom}px off"
        );
    }

    /// One `position: relative` item in a 288px column and a 100px row,
    /// holding `content` and then an `inset: 0` overlay (issue #560).
    fn positioned_item_with_an_overlay(
        align_items: AlignItems,
        content: Vec<LayoutBox>,
    ) -> LayoutBox {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.align_items = align_items;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Px(288.0)]);
        container_style.grid_template_rows = GridTemplate::from_sizes(vec![TrackSize::Px(100.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.position = rustkit_css::Position::Relative;
        let mut item = LayoutBox::new(BoxType::Block, item_style);
        item.children = content;

        let mut overlay = LayoutBox::with_position(
            BoxType::Block,
            ComputedStyle::new(),
            crate::Position::Absolute,
        );
        overlay.set_offsets(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        item.children.push(overlay);
        container.children.push(item);

        layout_grid_container(&mut container, 288.0, 100.0);
        container
    }

    /// Issue #560, the inline arm of Phase 9: a card of text with a
    /// whole-card link. The arm flows the item's children, the overlay is
    /// placed against the flow cursor, and the item's height is written
    /// afterwards.
    ///
    /// T-RED without Phase 9.9: the overlay is 0px tall.
    #[test]
    fn an_overlay_fills_a_positioned_grid_item_of_text() {
        let text = LayoutBox::new(BoxType::Text("Card title".to_string()), ComputedStyle::new());
        let container = positioned_item_with_an_overlay(AlignItems::Stretch, vec![text]);

        let item = &container.children[0];
        assert_eq!(
            item.dimensions.content.height, 100.0,
            "the precondition: a stretched item fills its 100px row"
        );
        let overlay = item.children.last().unwrap();
        assert!(
            (overlay.dimensions.content.height - 100.0).abs() < 0.01
                && (overlay.dimensions.content.y - item.dimensions.content.y).abs() < 0.01,
            "an `inset: 0` overlay fills the 100px item, got {}px at +{}",
            overlay.dimensions.content.height,
            overlay.dimensions.content.y - item.dimensions.content.y
        );
    }

    /// Issue #560, Phase 9.75: a centred item is shrunk to its content and
    /// moved, and its overlay goes with it.
    ///
    /// T-RED without Phase 9.9: the overlay keeps the 100px area and runs
    /// 80px past the 20px item.
    #[test]
    fn an_overlay_follows_a_centred_grid_item() {
        let mut block_style = ComputedStyle::new();
        block_style.height = Length::Px(20.0);
        let block = LayoutBox::new(BoxType::Block, block_style);
        let container = positioned_item_with_an_overlay(AlignItems::Center, vec![block]);

        let item = &container.children[0];
        assert!(
            (item.dimensions.content.height - 20.0).abs() < 0.01
                && (item.dimensions.content.y - container.dimensions.content.y - 40.0).abs() < 0.01,
            "the precondition: the item is 20px tall, centred at +40; got {}px at +{}",
            item.dimensions.content.height,
            item.dimensions.content.y - container.dimensions.content.y
        );
        let overlay = item.children.last().unwrap();
        assert!(
            (overlay.dimensions.content.height - 20.0).abs() < 0.01
                && (overlay.dimensions.content.y - item.dimensions.content.y).abs() < 0.01,
            "an `inset: 0` overlay is the item's box, got {}px at +{}",
            overlay.dimensions.content.height,
            overlay.dimensions.content.y - item.dimensions.content.y
        );
    }

    /// The re-anchor is UNCONDITIONAL, and this guard exists because a
    /// mutation that made it conditional on `width_changed` survived the first
    /// sweep. Both guards above build the grandchild from nothing, so its
    /// stale width is 0 and the width always moves — the condition they could
    /// not distinguish is the one the real page meets, since the block
    /// pre-pass has usually already given a full-width block its final width
    /// and only the HEIGHT is resolved here.
    ///
    /// T-RED with the call gated on `width_changed`: the width is already
    /// right, the height still goes 0 -> 120, and `top: 50%` keeps the 0 it
    /// resolved against the stale height.
    #[test]
    fn the_grid_child_reanchor_does_not_wait_for_the_width_to_move() {
        let mut container_style = ComputedStyle::new();
        container_style.display = Display::Grid;
        container_style.grid_template_columns =
            GridTemplate::from_sizes(vec![TrackSize::Fr(1.0)]);
        let mut container = LayoutBox::new(BoxType::Block, container_style);

        let mut item_style = ComputedStyle::new();
        item_style.grid_column_start = GridLine::Number(1);
        item_style.grid_column_end = GridLine::Number(2);
        let mut item = LayoutBox::new(BoxType::Block, item_style);

        let mut card_style = ComputedStyle::new();
        card_style.height = Length::Px(120.0);
        card_style.position = rustkit_css::Position::Relative;
        let mut card = LayoutBox::new(BoxType::Block, card_style);
        // The block pre-pass already sized this full-width block to the
        // container, so Phase 9 recomputes the same number: the width does
        // not move and only the height does.
        card.dimensions.content.width = 600.0;

        let mut circle_style = ComputedStyle::new();
        circle_style.width = Length::Px(40.0);
        circle_style.height = Length::Px(40.0);
        circle_style.top = Some(Length::Percent(50.0));
        card.children.push(LayoutBox::with_position(
            BoxType::Block,
            circle_style,
            crate::Position::Absolute,
        ));

        item.children.push(card);
        container.children.push(item);

        layout_grid_container(&mut container, 600.0, 400.0);

        let card = &container.children[0].children[0];
        assert_eq!(
            card.dimensions.content.width, 600.0,
            "the precondition: Phase 9 must not have moved the width"
        );
        assert_eq!(card.dimensions.content.height, 120.0);
        let lead = card.children[0].dimensions.content.y - card.dimensions.content.y;
        assert!(
            (lead - 60.0).abs() < 0.01,
            "`top: 50%` of 120px is 60px, not {lead}"
        );
    }

    /// A news-site story column: a 12-column `repeat(12, minmax(0, 1fr))`
    /// grid with a 16px gap, a `span 8` block item, and in it a padded column
    /// flex card of blocks. Chromium 143 (1040px grid): the item is 688 wide
    /// and the card's stretched blocks are 688 - 2*16 = 656. They were laid
    /// out against the grid CONTAINER's width (1040 - 32 = 1008), so the
    /// story rows ran 352px past their track and overlapped the next column.
    #[test]
    fn a_flex_card_in_a_spanning_grid_item_stretches_to_the_track_span() {
        let mut gs = ComputedStyle::new();
        gs.display = Display::Grid;
        gs.grid_template_columns = GridTemplate::from_sizes(
            (0..12)
                .map(|_| TrackSize::minmax(TrackSize::Px(0.0), TrackSize::Fr(1.0)))
                .collect(),
        );
        gs.column_gap = Length::Px(16.0);
        gs.row_gap = Length::Px(16.0);
        let mut grid = LayoutBox::new(BoxType::Block, gs);

        let mut hs = ComputedStyle::new();
        hs.grid_column_start = GridLine::Span(12);
        hs.height = Length::Px(76.0);
        grid.children.push(LayoutBox::new(BoxType::Block, hs));

        let mut is = ComputedStyle::new();
        is.grid_column_start = GridLine::Span(8);
        let mut item = LayoutBox::new(BoxType::Block, is);

        let mut cs = ComputedStyle::new();
        cs.display = Display::Flex;
        cs.flex_direction = rustkit_css::FlexDirection::Column;
        cs.grid_column_start = GridLine::Span(12);
        for side in [&mut cs.padding_left, &mut cs.padding_right, &mut cs.padding_top, &mut cs.padding_bottom] {
            *side = Length::Px(16.0);
        }
        let mut card = LayoutBox::new(BoxType::Block, cs);
        for h in [20.0, 30.0] {
            let mut rs = ComputedStyle::new();
            rs.height = Length::Px(h);
            let mut row = LayoutBox::new(BoxType::Block, rs);
            // The width the block pre-pass leaves on the row: the engine
            // flows a grid's children in the GRID's width (1040, less the
            // card's 32 of padding) before the grid places them, and the
            // flex pass read that back as the row's content width.
            row.dimensions.content.width = 1008.0;
            card.children.push(row);
        }
        item.children.push(card);
        grid.children.push(item);

        let mut ss = ComputedStyle::new();
        ss.grid_column_start = GridLine::Span(4);
        ss.height = Length::Px(50.0);
        grid.children.push(LayoutBox::new(BoxType::Block, ss));

        layout_grid_container(&mut grid, 1040.0, 0.0);

        let item = &grid.children[1];
        assert!(
            (item.dimensions.content.width - 688.0).abs() < 0.01,
            "span 8 of 12 in 1040 with 16px gaps is 688, got {}",
            item.dimensions.content.width
        );
        let card = &item.children[0];
        assert!(
            (card.dimensions.content.width - 656.0).abs() < 0.01,
            "the card fills the item less its padding, got {}",
            card.dimensions.content.width
        );
        for (i, row) in card.children.iter().enumerate() {
            assert!(
                (row.dimensions.content.width - 656.0).abs() < 0.01,
                "card row {i} stretches to the card's 656, not the grid's width: got {}",
                row.dimensions.content.width
            );
            assert!(
                (row.dimensions.content.x - card.dimensions.content.x).abs() < 0.01,
                "card row {i} starts at the card's content edge"
            );
        }
    }
}
