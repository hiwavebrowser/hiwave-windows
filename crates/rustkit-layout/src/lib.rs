//! # RustKit Layout
//!
//! Layout engine for the RustKit browser engine.
//! Implements block and inline layout algorithms.
//!
//! ## Design Goals
//!
//! 1. **Block layout**: Stack boxes vertically with margin collapse
//! 2. **Inline layout**: Flow text and inline elements horizontally with wrapping
//! 3. **Text shaping**: Use DirectWrite for accurate text measurement
//! 4. **Display list**: Generate paint commands with correct z-order
//! 5. **Positioned elements**: Support relative, absolute, fixed, sticky
//! 6. **Float layout**: Basic float behavior and clearance
//! 7. **Stacking contexts**: Z-index based paint ordering
//! 8. **Text rendering**: Font fallback, decorations, line height

pub mod flex;
pub mod forms;
pub mod selection;
pub mod fragment;
pub mod grid;
pub mod incremental;
pub mod images;
pub mod hashers;
pub mod intrinsic_cache;
pub mod layout_memo;
pub mod margin_collapse;
pub mod multicol;
pub mod path_data;
pub mod scroll;
pub mod table;
mod pass_memo;
mod retained_text;
mod paint;
pub use paint::{
    background_tiles, clip_gradient_polygon, clip_polygon, clip_vector_command, path_contains,
    tint_mask_commands, BackgroundRepeat, BackgroundSize, BorderRadius, CornerRadius,
    DisplayCommand, DisplayList, ImageDrawRect, ObjectFit, TextDecorationStyleValue,
};
#[allow(unused_imports)]
pub(crate) use paint::{parse_length, ShapeClip};
#[cfg(test)]
pub(crate) use paint::border_dash_pattern;
mod baseline;
pub use baseline::{half_leading, normal_line_height, resolve_line_height, run_line_height};
#[allow(unused_imports)]
pub(crate) use baseline::{
    blink_baseline_offset, is_inline_level_oof, line_advance, open_line_advance, seat_metrics,
    used_font_line_height,
};
mod block_layout;
pub(crate) use block_layout::FloatSides;
mod block_sizing;
#[allow(unused_imports)]
pub(crate) use block_sizing::{auto_width_shrinks_to_fit, shrink_to_fit_content_width};
mod inline_layout;
mod positioned;
mod replaced_forms;
pub use replaced_forms::{
    key_has_no_ratio, preferred_ratio_sizes, ratio_cross_content_size, replaced_content_size,
    NO_RATIO_KEY_PREFIX, UA_BUTTON_BORDER, UA_BUTTON_BORDER_H, UA_BUTTON_BORDER_V,
    UA_BUTTON_PADDING, UA_BUTTON_PADDING_H, UA_BUTTON_PADDING_V,
};
#[allow(unused_imports)]
pub(crate) use replaced_forms::{
    aspect_ratio_content_height, button_border_box_width, button_box_sides,
    form_control_intrinsic_size, text_input_content_width,
};
mod panel;
pub use panel::PaintCommands;
pub mod text;
mod text_memo;
mod float_ctx;
pub use float_ctx::{FloatContext, FloatExclusion};
#[cfg(test)]
pub(crate) use float_ctx::rects_overlap;
mod hit_test;
pub use hit_test::{HitOverflowMark, HitTestAncestor, HitTestResult, ScrollerGap, StackEntry, StackGen, StackOrder, StackOrderCache};
#[allow(unused_imports)]
pub(crate) use hit_test::{apply_affine, invert_affine};
mod text_measure;
#[allow(deprecated)]
pub use text_measure::{
    begin_layout_pass, begin_paint_pass, line_run_memo_counts, measure_text,
    measure_text_advanced, measure_text_simple, measure_text_with_spacing,
    shape_line_advances, shape_line_run, text_pair_kerning,
};
#[allow(unused_imports)]
pub(crate) use text_measure::{
    char_advances_of, char_faces_of, paint_line, shape_line_uncached, shape_text_metrics,
    style_spacing_px, text_input_spacing, PaintedLine, LINE_RUN_MEMO, TEXT_MEASURE_MEMO_CAP,
};
#[cfg(test)]
pub(crate) use text_measure::{TEXT_MEASURE_KEYS, TEXT_SHAPES};

mod filter;
pub use filter::{filter_color_matrix, filter_steps, ColorMatrix as FilterColorMatrix, FilterStep};
#[cfg(test)]
mod box_opacity_tests;

#[cfg(test)]
mod flex_container_height_unit_tests;

#[cfg(test)]
mod flex_item_relayout_tests;

#[cfg(test)]
mod flex_resolve_tests;

#[cfg(test)]
mod float_line_wrap_tests;
#[cfg(test)]
mod text_memo_step_tests;
#[cfg(test)]
mod text_relayout_memo_tests;
#[cfg(test)]
mod float_in_items_unit_tests;

#[cfg(test)]
mod flex_auto_margin_relayout_tests;

#[cfg(test)]
mod flex_item_min_height_tests;

#[cfg(test)]
mod fit_content_width_tests;

#[cfg(test)]
mod emoji_cluster_tests;

#[cfg(test)]
mod zero_width_column_stretch_tests;
#[cfg(test)]
mod flex_item_specified_width_min_tests;
#[cfg(test)]
mod flex_item_cross_guess_tests;
#[cfg(test)]
mod primary_emoji_font_tests;

#[cfg(test)]
mod element_scroll_extent_tests;
#[cfg(test)]
mod element_scroll_helper_tests;
#[cfg(test)]
mod relative_offset_unit_tests;
#[cfg(test)]
mod min_max_height_unit_tests;
#[cfg(test)]
mod abspos_image_reanchor_tests;
#[cfg(test)]
mod abspos_percent_child_tests;

#[cfg(test)]
mod percent_height_definite_tests;
#[cfg(test)]
mod form_control_content_box_tests;
#[cfg(test)]
mod form_control_appearance_tests;

#[cfg(test)]
mod replaced_size_unit_tests;

#[cfg(test)]
mod replaced_transferred_width_tests;

#[cfg(test)]
mod shaped_run_tests;

#[cfg(test)]
mod sizing_equivalence_tests;

#[cfg(test)]
mod table_layout_tests;

#[cfg(test)]
mod grid_item_collapse_tests;
#[cfg(test)]
mod own_context_collapse_tests;

#[cfg(test)]
mod clip_rect_unit_tests;

#[cfg(test)]
mod word_shape_cache_tests;
#[cfg(test)]
mod wrapped_inline_align_unit_tests;

pub use flex::{layout_flex_container, Axis, FlexItem, FlexLine};
pub use forms::{
    calculate_caret_position, calculate_selection_rects, render_button, render_checkbox,
    render_input, render_radio, CaretInfo, InputLayout, InputState, SelectionInfo,
};
pub use grid::{layout_grid_container, GridItem, GridLayout, GridTrack};
pub use images::{
    calculate_intrinsic_size, calculate_placeholder_size, render_background_image,
    render_broken_image, render_image, ImageLayoutInfo,
};
pub use incremental::layout_visits;
pub use intrinsic_cache::IntrinsicSizingMode;
pub use margin_collapse::{
    collapse_margins, establishes_bfc, is_margin_collapsible_through,
    should_collapse_with_first_child, should_collapse_with_last_child, CollapsibleMargin,
};
/// The document-scoped web-font registry (`@font-face` faces the engine
/// installs per view). Re-exported so the engine reaches it through the
/// crate that owns the loader rather than depending on rustkit-text directly.
pub use rustkit_text::webfonts;
pub use scroll::{
    calculate_scroll_into_view, handle_wheel_event, is_scroll_container, render_scrollbars,
    ScrollAlignment, ScrollMomentum, ScrollState, Scrollbar, ScrollbarOrientation, StickyOffsets,
    StickyState, WheelDeltaMode,
};
pub use text::{
    apply_text_transform, collapse_whitespace, FontCache, FontCacheKey, FontDisplay, FontFaceRule,
    FontFamilyChain, FontLoader, LineHeight, PositionedGlyph, ShapedRun, TextDecoration, TextError,
    TextMetrics, TextShaper, TopLevelSite, TARGET_FONT_BACKEND, TEXT_METRICS_ARE_FONT_DERIVED,
    TEXT_SHAPER_BACKEND,
};
pub use text::{FaceIdentity, FaceSynthesis, GlyphRun, RunGlyph};

use rustkit_css::{Color, ComputedStyle, Length};
#[cfg(test)]
use rustkit_css::{BorderStyle, BoxSizing, TextAlign};
#[cfg(test)]
use std::collections::HashMap;

/// The `word-break` the line breaker should run with.
///
/// css-text-3 §5.3: `line-break: anywhere` puts a soft wrap opportunity
/// around every typographic character unit, "disregarding any prohibition
/// against line breaks" — including `word-break: keep-all` on the same
/// element. The breaker models exactly that set of opportunities for
/// `break-all` (every grapheme boundary is a REAL opportunity, used in normal
/// line filling), so `anywhere` maps onto it here rather than onto
/// `overflow-wrap: anywhere`, whose emergency breaks only fire for a word
/// that overflows a line on its own.
pub fn effective_word_break(style: &ComputedStyle) -> rustkit_css::WordBreak {
    if style.line_break == rustkit_css::LineBreak::Anywhere {
        rustkit_css::WordBreak::BreakAll
    } else {
        style.word_break
    }
}
use thiserror::Error;

/// Errors that can occur in layout.
#[derive(Error, Debug)]
pub enum LayoutError {
    #[error("Layout failed: {0}")]
    LayoutFailed(String),

    #[error("Text shaping error: {0}")]
    TextShapingError(String),
}



/// CSS position property values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

/// CSS `float` / `clear` values live on `ComputedStyle`; re-exported so
/// existing `rustkit_layout::{Float, Clear}` paths keep working.
pub use rustkit_css::{Clear, Float};

/// Offset values for positioned elements.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PositionOffsets {
    pub top: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
}


/// INLINE-MID-LINE: the line a non-atomic inline starts on, handed down by
/// the block's inline loop (CSS2 §9.4.2: an inline box is split across line
/// boxes). `left` and `width` are the line box's absolute left edge and
/// width, `line_top` its absolute top, and `pen` how far along it the inline
/// starts. Lines after the first start at `left`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InlineFlow {
    pub left: f32,
    pub width: f32,
    pub line_top: f32,
    pub pen: f32,
}



/// Margin collapse context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MarginCollapseContext {
    /// Pending positive margin.
    pub positive_margin: f32,
    /// Pending negative margin.
    pub negative_margin: f32,
    /// The boxes laid out against this context are formatting roots (flex /
    /// grid items, the root element): their own margins never collapse
    /// through them with their children's (CSS 2.1 §8.3.1, css-flexbox-1
    /// §4). The container that owns the context sets this.
    pub children_are_formatting_roots: bool,
    /// The owner already adjoined its first in-flow block child's top-margin
    /// chain into ITS OWN context (parent/first-child through-collapse). The
    /// first in-flow block child takes this flag and contributes no top
    /// margin of its own — that margin sits above the parent's border box.
    pub first_child_top_adjoined: bool,
    /// The owner's bottom edge is open (no border/padding-bottom, auto
    /// height, no BFC): the last in-flow child's bottom margin stays pending
    /// in the context on return so the owner can adjoin it to its own bottom
    /// margin, instead of being materialized into the content height.
    pub last_child_collapses_through: bool,
    /// The box just laid out against this context has no height and nothing
    /// between its margins, so they stay pending here with the ones before it
    /// and the flow does not advance past it (CSS 2.1 §8.3.1).
    pub child_collapsed_through: bool,
}

impl MarginCollapseContext {
    /// Create a new margin collapse context.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adjoin another context's pending margins into this one (positive and
    /// negative parts kept separate, as §8.3.1's max-positive + min-negative
    /// rule requires).
    pub fn absorb(&mut self, other: &MarginCollapseContext) {
        self.add_margin(other.positive_margin);
        self.add_margin(other.negative_margin);
    }

    /// Add a margin to the collapse context.
    pub fn add_margin(&mut self, margin: f32) {
        if margin >= 0.0 {
            self.positive_margin = self.positive_margin.max(margin);
        } else {
            self.negative_margin = self.negative_margin.min(margin);
        }
    }

    /// Resolve the collapsed margin.
    pub fn resolve(&self) -> f32 {
        self.positive_margin + self.negative_margin
    }

    /// Reset the context.
    pub fn reset(&mut self) {
        self.positive_margin = 0.0;
        self.negative_margin = 0.0;
    }
}

/// A 2D rectangle.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn zero() -> Self {
        Self::default()
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// Edge sizes (margin, padding, border).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EdgeSizes {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl EdgeSizes {
    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

/// Box dimensions including content, padding, border, and margin.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dimensions {
    /// Content area.
    pub content: Rect,
    /// Padding.
    pub padding: EdgeSizes,
    /// Border.
    pub border: EdgeSizes,
    /// Margin.
    pub margin: EdgeSizes,
    /// CH2.E7: the space a classic (styled) scrollbar takes, between the
    /// padding and the border: `right` for the vertical bar, `bottom` for
    /// the horizontal one (`left`/`top` stay 0 until RTL bars). It is not
    /// border: `getComputedStyle().borderRightWidth`, `clientLeft` and the
    /// border painter read `border` alone, and `clientWidth` (the padding
    /// box) excludes it, as in Chrome. The border box includes it.
    pub scrollbar: EdgeSizes,
}

impl Dimensions {
    /// The border plus the scrollbar gutter on each side: what lies
    /// between the padding box and the border box. Layout sums that size
    /// a box from its border box read this, not `border`.
    pub fn border_with_gutter(&self) -> EdgeSizes {
        EdgeSizes {
            top: self.border.top + self.scrollbar.top,
            right: self.border.right + self.scrollbar.right,
            bottom: self.border.bottom + self.scrollbar.bottom,
            left: self.border.left + self.scrollbar.left,
        }
    }

    /// Get the padding box (content + padding).
    pub fn padding_box(&self) -> Rect {
        Rect {
            x: self.content.x - self.padding.left,
            y: self.content.y - self.padding.top,
            width: self.content.width + self.padding.horizontal(),
            height: self.content.height + self.padding.vertical(),
        }
    }

    /// Get the border box (content + padding + border).
    pub fn border_box(&self) -> Rect {
        let pb = self.padding_box();
        let frame = self.border_with_gutter();
        Rect {
            x: pb.x - frame.left,
            y: pb.y - frame.top,
            width: pb.width + frame.horizontal(),
            height: pb.height + frame.vertical(),
        }
    }

    /// Get the margin box (content + padding + border + margin).
    pub fn margin_box(&self) -> Rect {
        let bb = self.border_box();
        Rect {
            x: bb.x - self.margin.left,
            y: bb.y - self.margin.top,
            width: bb.width + self.margin.horizontal(),
            height: bb.height + self.margin.vertical(),
        }
    }
}

/// Type of layout box.
#[derive(Debug, Clone, PartialEq)]
pub enum BoxType {
    /// Block-level box.
    Block,
    /// Inline-level box.
    Inline,
    /// Anonymous block (for grouping inline content).
    AnonymousBlock,
    /// Text run.
    Text(String),
    /// Replaced element (image).
    /// Contains: (url, natural_width, natural_height)
    Image {
        url: String,
        natural_width: f32,
        natural_height: f32,
    },
    /// Form control (input, button, textarea, select).
    FormControl(FormControlType),
    /// A forced line break (`<br>`, CSS 2.1 §9.4.2): closes the current
    /// line box in its parent's inline flow, occupies no space, paints
    /// nothing. Before this variant existed `<br>` was an empty inline that
    /// the tree builder filtered out, so "a<br>b" rendered on one line on
    /// every page.
    LineBreak,
}


/// Type of form control for layout/rendering.
#[derive(Debug, Clone, PartialEq)]
pub enum FormControlType {
    /// Text input field.
    TextInput {
        value: String,
        placeholder: String,
        input_type: String, // "text", "password", "email", etc.
        /// The `size` attribute: how many characters wide the field is
        /// built (HTML §4.10.5.3.2); 20 when absent or not a positive
        /// number.
        size: u32,
    },
    /// Multi-line text area.
    TextArea {
        value: String,
        placeholder: String,
        rows: u32,
        cols: u32,
    },
    /// Button element.
    Button {
        label: String,
        button_type: String, // "submit", "button", "reset"
    },
    /// Checkbox input.
    Checkbox { checked: bool },
    /// Radio button input.
    Radio { checked: bool, name: String },
    /// Select dropdown (placeholder for future).
    Select {
        options: Vec<String>,
        selected_index: Option<usize>,
        /// The `size` attribute (visible rows); 0 when unspecified.
        /// size > 1 (or `multiple`) renders as an inline listbox, not a
        /// dropdown — Chrome CfT-148 builds 16px per visible row + 2px.
        size: u32,
        /// Every selected option, ascending. A list box paints each one:
        /// `multiple` can carry several, and a list box whose options have
        /// no `selected` carries none (HTML §4.10.7 — only a drop-down
        /// falls back to its first option).
        selected: Vec<usize>,
    },
}

/// What a `DisplayCommand::TextInput` is, beyond a line of text in a frame.
/// The control's type used to stop at layout: every text-like control
/// reached paint as the same command, so a password painted its value and a
/// `<select>` painted as an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextControlKind {
    /// `<input>` of a text-like type.
    #[default]
    Text,
    /// `<input type=password>`. `value` holds one bullet per character;
    /// the characters themselves never enter the display list.
    Password,
    /// `<textarea>`.
    TextArea,
    /// A drop-down `<select>`: `value` is the selected option's label and
    /// the painter adds the arrow.
    MenuList,
}

/// The glyph a password field paints for each character of its value
/// (Chrome's `-webkit-text-security: disc`).
pub const PASSWORD_MASK: char = '\u{2022}';

/// Height of one option row in a list box at `font_size` (Chrome CfT-148:
/// 16px at the 13.333px UA control font).
pub(crate) fn list_box_row_height(font_size: f32) -> f32 {
    16.0 * font_size / (40.0 / 3.0)
}

/// Stacking context for z-index ordering.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StackingContext {
    /// Z-index value (0 for auto).
    pub z_index: i32,
    /// Whether this creates a new stacking context.
    pub creates_context: bool,
    /// Positioned children in this stacking context.
    pub positioned_children: Vec<usize>,
}

/// Where some characters of a text run came from: the DOM text node
/// `node`, whose white-space-collapsed text (see [`collapse_map`]) supplies
/// `len` characters from its character `skip` on, at the run's character
/// `at`. Runs join adjacent text nodes and strip collapsed spaces at their
/// edges, so a run can have several sources and a source can start part
/// way into its node's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSource {
    pub node: usize,
    pub at: usize,
    pub skip: usize,
    pub len: usize,
    /// Whether the node's white space collapses (it does not under the pre
    /// family): the same rule the run was built with.
    pub collapsible: bool,
}

/// For each character of a DOM text node, the index of the character it
/// becomes in the white-space-collapsed text (css-text §4.1, as the
/// engine's box builder collapses it: document white space runs become one
/// space, at the index of that space), plus one final entry for the end of
/// the text. Under `collapsible == false` the map is the identity.
pub fn collapse_map(text: &str, collapsible: bool) -> Vec<usize> {
    let mut map = Vec::with_capacity(text.len() + 1);
    if !collapsible {
        let n = text.chars().count();
        map.extend(0..=n);
        return map;
    }
    let mut out = 0usize;
    let mut in_ws = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            if !in_ws {
                in_ws = true;
            }
            map.push(out);
        } else {
            if in_ws {
                out += 1;
                in_ws = false;
            }
            map.push(out);
            out += 1;
        }
    }
    if in_ws {
        out += 1;
    }
    map.push(out);
    map
}

/// The selection colour Chrome paints behind selected text and behind the
/// selected part of a text control's value (macOS light appearance).
pub const SELECTION_COLOR: Color = Color { r: 180, g: 215, b: 255, a: 1.0 };

/// One line of a wrapped text box.
///
/// Populated by `layout_text` when a `BoxType::Text` box wraps onto multiple
/// lines; `None`/absent means the box is a single run (the pre-wrap layout
/// model) and renders exactly as before.
#[derive(Debug, Clone)]
pub struct TextLine {
    /// The line's text content (whitespace at the break point removed).
    pub text: String,
    /// Measured width of this line in px.
    pub width: f32,
    /// X offset from the box's content origin (per-line text-align).
    pub x_offset: f32,
    /// `text-align: justify` (css-text-3 §7.3): extra advance added to each
    /// word separator on this line so the line fills the container. 0 on
    /// every line that is not justified — the last line of a run (the block's
    /// last line, or a line that continues into a sibling) keeps its natural
    /// spacing, as does a line with no justification opportunity.
    pub justify_space: f32,
}

impl TextLine {
    /// Justification opportunities on this line: the word separators
    /// css-text-3 §7.3 lists that this engine can expand (U+0020 and
    /// U+00A0 — both shape as one glyph with its own advance).
    pub fn justification_opportunities(text: &str) -> usize {
        text.chars().filter(|c| Self::is_word_separator(*c)).count()
    }

    /// Whether `c` is a word separator that justification expands.
    pub fn is_word_separator(c: char) -> bool {
        matches!(c, ' ' | '\u{a0}')
    }

    /// The width a justified line's INK spans before expansion: the
    /// trimmed text shaped by the same advance path paint uses
    /// (`shape_line_advances`, letter/word-spacing applied). `TextLine::width`
    /// is not that number — the wrap keeps the collapsible space at the
    /// break point in both `text` and `width` (Georgia 17.6px: 4.4px), and
    /// slack measured against it left every justified line 4px short of the
    /// container. `None` when the shaper cannot give per-char advances
    /// (ligature clusters): paint cannot expand such a line either.
    pub fn natural_ink_width(
        text: &str,
        style: &rustkit_css::ComputedStyle,
        font_size: f32,
    ) -> Option<f32> {
        let trimmed = text.trim_end();
        if trimmed.is_empty() {
            return None;
        }
        shape_line_advances(trimmed, style, font_size).map(|adv| adv.iter().sum())
    }

    /// The page-space rect of visual line `index` of a wrapped text box.
    ///
    /// ONE definition of where a line fragment sits, so paint and the layout
    /// export cannot drift apart about it. `render_text` seats its per-line
    /// commands at `x + l.x_offset` and `content_y + i * line_height`; this is
    /// that rule, and `render_text` calls it rather than restating it.
    ///
    /// `justify_space` is folded into the width the way paint folds it: a
    /// justified line's ink reaches past `TextLine::width` by one expansion
    /// per word separator, and a rect that ignored it would be short of the
    /// glyphs it is supposed to bound.
    pub fn fragment_rect(
        &self,
        index: usize,
        content_x: f32,
        content_y: f32,
        line_height: f32,
        pitch: f32,
    ) -> Rect {
        let expansion =
            self.justify_space * Self::justification_opportunities(self.text.trim_end()) as f32;
        Rect {
            x: content_x + self.x_offset,
            y: content_y + index as f32 * pitch,
            width: self.width + expansion,
            height: line_height,
        }
    }
}

/// Identity of the DOM element a layout box was generated from.
///
/// This exists so the geometry oracle can JOIN RustKit's exported layout tree
/// against Chrome's `layout-rects.json`, which is keyed by selector. Positional
/// matching is not an option: the two trees do not agree box-for-box (Chrome
/// skips zero-size and non-rendered elements; RustKit synthesizes anonymous
/// boxes), so pairing by index produces a confident WRONG answer rather than a
/// missing one.
///
/// `LayoutBox::identity` is `Option` on purpose and the `Option` is load-bearing:
/// anonymous boxes and text boxes have NO originating element, so they carry
/// `None` and must be EXCLUDED from comparison. Giving them a synthesized
/// identity would silently pair them with real Chrome elements and report
/// geometry failures that do not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementIdentity {
    /// Document-order index of the originating element, assigned during layout
    /// tree construction. Stable within a single build; not stable across
    /// builds of different documents.
    pub element_id: usize,
    /// Lowercased tag name, e.g. `div`.
    pub tag: String,
    /// Chrome-compatible selector, the join key against `layout-rects.json`.
    /// Produced by mirroring `getSelector()` from the baseline capture script.
    pub selector: String,
}


/// A length that resolves to zero whatever its base (`auto` margins on a
/// non-replaced inline are zero too).
pub(crate) fn is_zero_length(l: &Length) -> bool {
    match l {
        Length::Zero | Length::Auto => true,
        Length::Px(v) | Length::Em(v) | Length::Rem(v) | Length::Percent(v) => *v == 0.0,
        _ => false,
    }
}

/// Layout snapshots share the large computed style until a pass actually
/// changes it. The saved pre-layout tree must never observe those writes.
#[derive(Clone, PartialEq)]
pub struct LayoutStyle(std::sync::Arc<ComputedStyle>);

impl From<ComputedStyle> for LayoutStyle {
    fn from(style: ComputedStyle) -> Self {
        Self(std::sync::Arc::new(style))
    }
}

impl From<Box<ComputedStyle>> for LayoutStyle {
    fn from(style: Box<ComputedStyle>) -> Self {
        Self(style.into())
    }
}

impl std::ops::Deref for LayoutStyle {
    type Target = ComputedStyle;

    fn deref(&self) -> &ComputedStyle {
        &self.0
    }
}

impl std::ops::DerefMut for LayoutStyle {
    fn deref_mut(&mut self) -> &mut ComputedStyle {
        std::sync::Arc::make_mut(&mut self.0)
    }
}

impl std::fmt::Debug for LayoutStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}

/// A layout box in the layout tree.
#[derive(Debug, Clone)]
pub struct LayoutBox {
    /// Box type.
    pub box_type: BoxType,
    /// Computed dimensions.
    pub dimensions: Dimensions,
    /// Shared across snapshots, copied on the first write.
    pub style: LayoutStyle,
    /// Child boxes.
    pub children: Vec<LayoutBox>,
    /// CSS position property.
    pub position: Position,
    /// Position offsets (top, right, bottom, left).
    pub offsets: PositionOffsets,
    /// Float property.
    pub float: Float,
    /// Clear property.
    pub clear: Clear,
    /// Z-index for stacking.
    pub z_index: i32,
    /// Whether this box creates a stacking context.
    pub stacking_context: Option<StackingContext>,
    /// Reference to containing block (for positioned elements).
    #[allow(dead_code)]
    pub containing_block_index: Option<usize>,
    /// Viewport dimensions for resolving vh/vw units.
    pub viewport: (f32, f32),
    /// Sticky positioning state (for position: sticky elements).
    pub sticky_state: Option<StickyState>,
    /// Optional element ID for intrinsic sizing cache.
    /// When set, enables caching of min-content/max-content calculations.
    pub element_id: Option<usize>,
    /// Identity of the originating DOM element, or `None` for anonymous and
    /// text boxes (which have no element and are excluded from oracle joins).
    /// Kept in lockstep with `element_id`; see `ElementIdentity`.
    /// Tree snapshots share the selector path and tag until a rename or renumber.
    pub identity: Option<std::sync::Arc<ElementIdentity>>,
    /// Resolved `href` when this box came from an `<a href>`. Hit testing
    /// reports the nearest such ancestor so a click on a link's text (or on
    /// an image inside it) navigates, without the hit path needing DOM
    /// access.
    pub link_href: Option<String>,
    /// Caret offset when this box is the FOCUSED text control, else `None`.
    /// Set by the engine at layout-build time from live edit state; the
    /// painter uses it to draw the caret and the focus ring. This was
    /// previously impossible ("focus tracking requires DOM node ID in
    /// LayoutBox") and is unblocked by `node_id` below.
    pub focused_caret: Option<usize>,
    /// The selected characters `[start, end)` of the FOCUSED text control's
    /// value, when its selection is not collapsed. Set with `focused_caret`;
    /// the painter fills them with the selection colour behind the text.
    pub focused_selection: Option<(usize, usize)>,
    /// For a text run: which DOM text nodes its characters came from (see
    /// [`TextSource`]). Empty for every other box. Mouse selection maps a
    /// point in the run back to a node and offset through it, and painting
    /// maps a document selection forward onto the run's characters.
    pub text_sources: Vec<TextSource>,
    /// Raw `NodeId` of the originating DOM node, when there is one.
    ///
    /// Carried as a plain `usize` so `rustkit-layout` keeps no dependency on
    /// `rustkit-dom`; the engine converts back at the boundary. This is the
    /// long-standing "requires node_id tracking in LayoutBox" TODO that
    /// blocked click-to-focus and keyboard dispatch — without it a hit test
    /// can locate a box but not the element it came from.
    pub node_id: Option<usize>,
    /// Wrapped lines for text boxes (`None` = single-run text, no wrap).
    pub text_lines: Option<Vec<TextLine>>,
    /// FLOW offset of visual line 0 when this text box was laid out
    /// MID-LINE by `layout_text_in_flow` (phase-5 split): line 0 starts at
    /// the inline cursor, not the container origin. `None` = block-path
    /// text (lone run or pure wrap). IFC Slice B2 uses this to tell "align
    /// every visual line" apart from "this line record owns only the LAST
    /// visual line" — a mid-line first fragment must never be re-aligned
    /// as if it owned its whole line.
    pub text_flow_first_offset: Option<f32>,
    /// INLINE-MID-LINE: set by a block's inline loop just before it lays out
    /// a non-atomic inline, so the inline's text can start at the current
    /// pen position and wrap at the line box's width (`layout_inline`).
    /// Taken (cleared) by the layout that reads it.
    pub(crate) inline_flow: Option<InlineFlow>,
    /// INLINE-MID-LINE: what an inline laid out with `inline_flow` left
    /// behind when its content wrapped: `(line boxes it spans, absolute x
    /// where its last line ends, the last wrapped run's line height)`.
    /// `None` when it stayed on one line (or was not laid out in flow).
    pub(crate) inline_flow_end: Option<(usize, f32, f32)>,
    /// Set by the parent before it lays this box out: the parent's height
    /// depends on its content, so a percentage `height` here computes to
    /// `auto` (CSS 2.1 §10.5) instead of taking the viewport fallback. Only
    /// an auto-height out-of-flow parent (and the auto-height in-flow chain
    /// under it) sets it today; see `mark_percent_height_bases`.
    pub(crate) percent_height_is_auto: bool,
    /// LAY1: the content width and the percentage base this box's in-flow
    /// children were last laid out against on the block path (`None`: no
    /// base, or not known). A re-anchor that finds the same used width AND
    /// height leaves them as they are; one that stretches the box wider at
    /// the same height lays them out again (#1043 R1, review 5860844422).
    pub(crate) children_laid_at: Option<(f32, f32)>,
    /// LAY1: an absolutely positioned box whose parent is its containing
    /// block and knows its own height: that padding box, set by the parent
    /// before the flow pass lays the box out, so the box's children are
    /// laid out against its used height at once instead of again at the
    /// re-anchor (nested `inset: 0` layers would cost 2.5x per level).
    pub(crate) abspos_cb_hint: Option<Rect>,
    /// Set on the engine's layout root, an anonymous stand-in for `<html>`
    /// whose own style is the default (html's computed style only feeds
    /// inheritance): html's specified `height`. The root's children resolve
    /// percentage heights against it, taken against the initial containing
    /// block (the viewport), so `html, body { height: 100% }` keeps body at
    /// the viewport's height while an `auto` html makes body's `100%` auto.
    pub root_element_height: Option<Length>,
    /// `colspan` / `rowspan` of a table cell (and `span` of a column or
    /// column group), from the HTML attributes. 1×1 for every other box.
    pub table_span: table::TableSpan,
    /// On a table box: the caption height table.rs moved the border box
    /// down by, and the top margin it wrote, so a pass that re-lays out the
    /// contents without recomputing the box (flex relayout) does not shift
    /// it twice.
    pub(crate) table_caption_shift: Option<(f32, f32)>,
    /// CSS 2.1 §9.5: the floats of the block formatting context this box's
    /// content shares with its parent, in PAGE coordinates. Set by the
    /// parent's child loop before it lays out an in-flow block that does
    /// not establish a formatting context (`None` for every other box);
    /// this box's own child loop takes them so its line boxes are shortened
    /// beside them, and hands back the context — its own descendant floats
    /// added — for the parent to carry on to the following siblings.
    pub(crate) context_floats: Option<FloatContext>,
    /// Recorded results of this box's child layout for the current root layout (LAT21,
    /// `layout_memo`). Never an input to layout.
    pub(crate) layout_memo: Option<Box<layout_memo::BoxMemo>>,
    /// How far this box's content is scrolled (`scrollLeft`, `scrollTop`),
    /// when it is an element scroller. Set through a shared tree by the
    /// engine, from its per-view table, when script scrolls. Layout never
    /// reads it: the boxes under a scroller stay where layout put them, and
    /// the painter, the hit test and the geometry snapshot apply the offset.
    pub element_scroll: std::cell::Cell<(f32, f32)>,
    /// `position: sticky`: where the rule puts this box (`stamp_sticky`).
    /// Like `element_scroll`, layout never reads it: the box stays where the
    /// flow put it, and the painter, hit test and snapshot apply the shift.
    pub sticky_rule: std::cell::Cell<Option<rustkit_css::StickyRule>>,
    /// What `sticky_rule` gives at the current scroll (`stamp_sticky_shifts`).
    pub sticky_shift: std::cell::Cell<(f32, f32)>,
    /// On the root box: the path to each sticky box, outermost first.
    pub sticky_paths: std::cell::RefCell<Vec<Vec<usize>>>,
    /// CH2.E7: whether the overflow pass found this `overflow: auto`
    /// scroller overflowing (vertically, horizontally), so its styled
    /// scrollbar takes space (`scroll::LayoutBox::scrollbar_reserve`).
    pub scrollbar_overflows: std::cell::Cell<(bool, bool)>,
    /// Whether the pointer is over this scroller's thumb
    /// (`::-webkit-scrollbar-thumb:hover`). Set by the engine.
    pub scrollbar_thumb_hovered: std::cell::Cell<bool>,
    /// The engine's animation key of the `::before`/`::after` this box (or
    /// the text run under it) was generated for, `None` for every other
    /// box. A pseudo-element has no node of its own (`node_id` is `None`),
    /// so a paint-only animation frame finds its boxes by this.
    pub pseudo_animation_key: Option<usize>,
    /// The box is a flex or grid item: it establishes an independent
    /// formatting context whatever its own style says (css-flexbox-1 §3,
    /// css-grid-1 §6), so its auto height encloses its floats. Set by the
    /// flex and grid containers on their in-flow children.
    pub formatting_root: bool,
    /// SET2: the step between the lines of a WRAPPED text run when it is
    /// larger than the run's own line-height: every line box is the union of
    /// the block's strut and the run's box on the baseline (CSS2 §10.8), so a
    /// 12.8px `line-height: 1.5` run (19.2) in a 16px system-ui block steps
    /// 20.19 per line (Chrome for Testing 148). `None` steps by the run's
    /// line-height. Set by the block that places the run; the run's content
    /// height is then `line_height + (lines - 1) * pitch`.
    pub text_line_pitch: Option<f32>,
    /// Whether anything under this box can be hit outside its border box,
    /// as `mark_hit_overflow` found it for this layout: 0 not known (the
    /// hit test looks), 1 nothing (the hit test stops here), 2 something.
    pub hit_overflow: HitOverflowMark,
    /// This box's paint order (`LayoutBox::stack_entries`) as the hit test last read it, for this
    /// layout: every pointer move is a hit test. Emptied by `mark_hit_overflow`, which runs after the
    /// boxes change, before the next hit test.
    pub stack_order: StackOrderCache,
    /// On a layout's root: the generation its kept paint orders were made in (`forget_hit_overflow` starts
    /// a new one). 0 until first asked.
    pub stack_gen: StackGen,
}

thread_local! {
    /// How many `position: fixed` boxes this thread's layouts have placed.
    /// A root layout reads it before and after: a tree that placed none
    /// has none to re-anchor, and skips that walk (`reanchor_fixed_boxes`).
    pub(crate) static FIXED_BOXES_PLACED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}




impl LayoutBox {
    /// Create a new layout box.
    pub fn new(box_type: BoxType, style: impl Into<LayoutStyle>) -> Self {
        Self {
            box_type,
            dimensions: Dimensions::default(),
            style: style.into(),
            children: Vec::new(),
            position: Position::Static,
            offsets: PositionOffsets::default(),
            float: Float::None,
            clear: Clear::None,
            z_index: 0,
            stacking_context: None,
            containing_block_index: None,
            viewport: (0.0, 0.0),
            sticky_state: None,
            element_id: None,
            identity: None,
            link_href: None,
            focused_caret: None,
            focused_selection: None,
            text_sources: Vec::new(),
            node_id: None,
            text_lines: None,
            text_flow_first_offset: None,
            inline_flow: None,
            inline_flow_end: None,
            percent_height_is_auto: false,
            children_laid_at: None,
            abspos_cb_hint: None,
            root_element_height: None,
            table_span: table::TableSpan::default(),
            table_caption_shift: None,
            context_floats: None,
            layout_memo: None,
            element_scroll: std::cell::Cell::new((0.0, 0.0)),
            sticky_rule: std::cell::Cell::new(None),
            sticky_shift: std::cell::Cell::new((0.0, 0.0)),
            sticky_paths: std::cell::RefCell::new(Vec::new()),
            scrollbar_overflows: std::cell::Cell::new((false, false)),
            scrollbar_thumb_hovered: std::cell::Cell::new(false),
            pseudo_animation_key: None,
            formatting_root: false,
            text_line_pitch: None,
            hit_overflow: HitOverflowMark::default(),
            stack_order: StackOrderCache::default(),
            stack_gen: StackGen::default(),
        }
    }


    /// The scroll of the scroller with this node, anywhere under this box.
    pub(crate) fn element_scroll_of(&self, node: usize) -> (f32, f32) {
        if self.node_id == Some(node) && self.is_element_scroller() {
            return self.element_scroll.get();
        }
        self.children
            .iter()
            .map(|child| child.element_scroll_of(node))
            .find(|&offset| offset != (0.0, 0.0))
            .unwrap_or((0.0, 0.0))
    }

    /// Whether script can scroll this box: an element whose `overflow` is
    /// `hidden`, `scroll` or `auto` on either axis. `clip` does not make a
    /// scroller. `body` and `html` are left out: their overflow scrolls the
    /// viewport (a `body` that scrolls on its own, under an `html` that
    /// clips, does not take an offset yet).
    pub fn is_element_scroller(&self) -> bool {
        use rustkit_css::Overflow;
        let scrolls = |o: Overflow| matches!(o, Overflow::Hidden | Overflow::Scroll | Overflow::Auto);
        (scrolls(self.style.overflow_x) || scrolls(self.style.overflow_y))
            && self.node_id.is_some()
            && !matches!(self.box_type, BoxType::Text(_) | BoxType::LineBreak)
            && !self.identity.as_ref().is_some_and(|id| id.tag == "body" || id.tag == "html")
    }

    /// Whether what this box's content reaches past it is cut off, so it is
    /// not overflow of a scroller around it: a scroller, or `clip` both ways.
    pub fn clips_its_content(&self) -> bool {
        use rustkit_css::Overflow;
        self.is_element_scroller()
            || (self.style.overflow_x == Overflow::Clip && self.style.overflow_y == Overflow::Clip)
    }

    /// Grow (`right`, `bottom`) to what this box reaches, its descendants
    /// included, as overflow of a scroller around it.
    pub fn reach_as_overflow(&self, right: &mut f32, bottom: &mut f32) {
        let border = self.dimensions.border_box();
        *right = right.max(border.x + border.width);
        *bottom = bottom.max(border.y + border.height);
        if self.clips_its_content() {
            self.escaped_reach(right, bottom);
        } else {
            for child in &self.children {
                child.reach_as_overflow(right, bottom);
            }
        }
    }

    /// The absolute boxes under this clipping box whose containing block is
    /// above it: its clip does not cut them.
    pub(crate) fn escaped_reach(&self, right: &mut f32, bottom: &mut f32) {
        if self.holds_absolute_boxes() {
            return;
        }
        for child in &self.children {
            if child.position == Position::Absolute {
                child.reach_as_overflow(right, bottom);
            } else {
                child.escaped_reach(right, bottom);
            }
        }
    }

    /// How far this box's content can scroll on each axis: what its
    /// descendants reach, then its padding at that end, past its padding box.
    pub fn element_scroll_max(&self) -> (f32, f32) {
        let padding = self.dimensions.padding_box();
        let (mut right, mut bottom) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for child in &self.children {
            child.reach_as_overflow(&mut right, &mut bottom);
        }
        let own = &self.dimensions.padding;
        (
            (right + own.right - padding.x - padding.width).max(0.0),
            (bottom + own.bottom - padding.y - padding.height).max(0.0),
        )
    }

    /// Whether the wheel may move this scroller, on each axis. `hidden` scrolls
    /// from script only. `visible` next to anything but `visible` or `clip`
    /// computes to `auto`.
    pub fn wheel_axes(&self) -> (bool, bool) {
        use rustkit_css::Overflow;
        let axis = |own: Overflow, other: Overflow| match own {
            Overflow::Auto | Overflow::Scroll => true,
            Overflow::Visible => !matches!(other, Overflow::Visible | Overflow::Clip),
            _ => false,
        };
        (
            axis(self.style.overflow_x, self.style.overflow_y),
            axis(self.style.overflow_y, self.style.overflow_x),
        )
    }

    /// A hit in `child` passing up through this box: name this box in the
    /// hit's scroller chain, if it is one the child scrolls with.
    pub(crate) fn note_scroller_of_hit(&self, child: &LayoutBox, hit: &mut HitTestResult) {
        match child.position {
            Position::Fixed => hit.scroller_gap = ScrollerGap::ToTransform,
            Position::Absolute if hit.scroller_gap == ScrollerGap::None => {
                hit.scroller_gap = ScrollerGap::ToContainingBlock;
            }
            _ => {}
        }
        match hit.scroller_gap {
            ScrollerGap::ToContainingBlock if self.holds_absolute_boxes() => {
                hit.scroller_gap = ScrollerGap::None;
            }
            ScrollerGap::ToTransform if self.carries_fixed_boxes() => {
                hit.scroller_gap = ScrollerGap::None;
            }
            _ => {}
        }
        if hit.scroller_gap == ScrollerGap::None && self.is_element_scroller() {
            hit.scrollers.extend(self.node_id);
        }
    }

    /// Whether this box is the containing block of the absolute boxes inside
    /// it, as the painter reads it: `position: relative` is laid out as
    /// static, so the computed style says too.
    pub(crate) fn holds_absolute_boxes(&self) -> bool {
        // A transform, filter, perspective and the rest hold the absolute boxes under them as well as the
        // fixed ones (CSS Transforms 1 §2; Filter Effects 1 §3).
        self.position != Position::Static || self.style.position != rustkit_css::Position::Static || self.holds_fixed_boxes()
    }

    /// Create a new layout box with positioning.
    pub fn with_position(box_type: BoxType, style: ComputedStyle, position: Position) -> Self {
        let mut layout_box = Self::new(box_type, style);
        layout_box.position = position;

        // Create stacking context if positioned with z-index
        if position != Position::Static {
            layout_box.stacking_context = Some(StackingContext::default());
        }

        layout_box
    }

    /// Create a new layout box with float.
    pub fn with_float(box_type: BoxType, style: ComputedStyle, float: Float) -> Self {
        let mut layout_box = Self::new(box_type, style);
        layout_box.float = float;
        layout_box
    }

    /// Set z-index and create stacking context if needed.
    pub fn set_z_index(&mut self, z_index: i32) {
        self.z_index = z_index;
        if self.position != Position::Static {
            let mut ctx = self.stacking_context.take().unwrap_or_default();
            ctx.z_index = z_index;
            ctx.creates_context = true;
            self.stacking_context = Some(ctx);
        }
    }

    /// Set the element ID for intrinsic sizing cache support.
    ///
    /// When set, enables caching of expensive min-content/max-content
    /// calculations for this element across layout passes.
    pub fn set_element_id(&mut self, id: usize) {
        self.element_id = Some(id);
    }

    /// Get the element ID if set.
    pub fn element_id(&self) -> Option<usize> {
        self.element_id
    }

    /// Attach the originating element's identity.
    ///
    /// Sets `element_id` and `identity` together so the two can never disagree:
    /// a box with an identity always has the matching id, and a box without one
    /// has neither. Callers must NOT call this for anonymous or text boxes.
    pub fn set_identity(&mut self, identity: ElementIdentity) {
        self.element_id = Some(identity.element_id);
        self.identity = Some(std::sync::Arc::new(identity));
    }

    /// Renumber one element without changing an earlier snapshot. Anonymous
    /// boxes retain their lack of an identity.
    pub fn renumber(&mut self, number: usize) {
        if let Some(identity) = &mut self.identity {
            if identity.element_id != number {
                std::sync::Arc::make_mut(identity).element_id = number;
            }
            self.element_id = Some(number);
        }
    }

    /// Get the originating element's identity, if this box came from an element.
    pub fn identity(&self) -> Option<&ElementIdentity> {
        self.identity.as_deref()
    }

    /// The page-space rects of this text box's visual lines, or `None` when
    /// this box is not a wrapped text box.
    ///
    /// A single-run text box has no `text_lines` and its content rect already
    /// IS its one fragment, so there is nothing to enumerate; returning an
    /// empty vec for it would let a caller union zero rects and call the
    /// result an answer.
    ///
    /// The line height is recovered as `content.height / line_count` rather
    /// than re-derived from the style: both wrap paths SET the height as
    /// `line_count * line_height`, so the division returns the height that
    /// was actually used, including the metrics-dependent `normal` case that
    /// `resolve_line_height` alone does not see.
    pub fn text_line_fragments(&self) -> Option<Vec<Rect>> {
        let lines = match (&self.box_type, self.text_lines.as_ref()) {
            (BoxType::Text(_), Some(lines)) if !lines.is_empty() => lines,
            _ => return None,
        };
        let content = self.dimensions.content;
        // SET2: with a pitch the height is `line_height + (n - 1) * pitch`.
        let (line_height, pitch) = match self.text_line_pitch {
            Some(pitch) => (content.height - (lines.len() as f32 - 1.0) * pitch, pitch),
            None => {
                let lh = content.height / lines.len() as f32;
                (lh, lh)
            }
        };
        Some(
            lines
                .iter()
                .enumerate()
                .map(|(i, l)| l.fragment_rect(i, content.x, content.y, line_height, pitch))
                .collect(),
        )
    }

    /// The union of this inline's border box with every line fragment of the
    /// text inside it — the quantity Chrome's `getBoundingClientRect()`
    /// reports for an inline whose text wrapped across several line boxes.
    ///
    /// RustKit has no inline fragment model: an inline box is ONE box, one
    /// line tall, and the per-line records live on its text child. Chrome's
    /// rect for such an inline is the union of its fragments, so the two are
    /// not the same quantity and the difference is not a layout defect.
    /// Measured on the 26-case set, `article-typography`'s `pre > code`
    /// exported a height of 16.32 against Chrome's 148.38 while its text was
    /// laid out over 152.06 — a 132px geometry "failure" on content that is
    /// in the right place. This is the same class of error as the
    /// post-transform rect, and it is answered the same way: emit the
    /// corresponding quantity ALONGSIDE the layout rect and let the oracle
    /// prefer it. `border_box` keeps its meaning for every other reader.
    ///
    /// `None` unless this is an inline box with a text descendant that
    /// actually occupies more than one line. That condition is STRUCTURAL,
    /// not a magnitude threshold: a single-line inline's text child is a line
    /// box and so is routinely taller than the inline's content area, and a
    /// "union is bigger than the box" test would sweep all of those in and
    /// invent a second rect for elements that have exactly one fragment.
    ///
    /// Only multi-line descendants contribute. A single-line sibling run is
    /// already inside the inline's own fragment, and adding its line box
    /// would grow the union by that run's leading rather than by anything
    /// Chrome measures.
    ///
    /// VERTICALLY the union is the inline's OWN box stepped down the line
    /// boxes, not the line boxes themselves. A non-replaced inline's fragment
    /// rect is its content area (font ascent + descent) plus its padding and
    /// border; it is NOT line-height tall, which is why `about`'s
    /// `span.highlight` measures 17.00 in Chrome under a 28.16px line box.
    /// The first cut of this function unioned the text child's line boxes and
    /// the 26-case board caught it: the union started a half-leading ABOVE
    /// the element (`article-typography` 1249.52 against the box's 1254.03),
    /// so the `y` axis of both affected elements got WORSE while their
    /// `height` got better. Anchoring at the box and stepping by the line
    /// height keeps `y` exact and leaves a residual that is line-height
    /// disagreement — a real defect, in P4's family.
    pub fn inline_fragment_union(&self) -> Option<Rect> {
        if !matches!(self.box_type, BoxType::Inline) {
            return None;
        }

        // `drop` is how far BELOW this inline's own fragment the last line
        // box starts: `(line_count - 1) * line_height`, the largest over the
        // wrapped descendants. `reach` is the bottom of the last line box.
        // `frags` collects the horizontal extents only.
        //
        // A run laid out mid-line (INLINE-MID-LINE) can start on a later line
        // than the inline's first, after a run before it wrapped, so its
        // drop is counted from the top of the inline's first run, not its own.
        //
        // `skip` is how far the first run's leading EMPTY lines reach below the inline's top: a
        // run that starts with a forced break at a line end (pre-wrap `1 2 3<span>\n4 5\n</span>`)
        // has a zero-width fragment on that line, and Chrome's union skips empty rects
        // (SPAN-UNION-SKIPS-EMPTY: 40 for the span's `4` and `5` lines, where counting the empty
        // first line gave 60). Empty fragments add nothing horizontally either.
        fn collect(
            b: &LayoutBox,
            frags: &mut Vec<Rect>,
            drop: &mut f32,
            reach: &mut f32,
            top: &mut Option<f32>,
            skip: &mut Option<f32>,
        ) {
            let first_run = matches!(b.box_type, BoxType::Text(_)) && top.is_none();
            if matches!(b.box_type, BoxType::Text(_)) {
                top.get_or_insert(b.dimensions.content.y);
            }
            if let Some(f) = b.text_line_fragments() {
                let content = b.dimensions.content;
                let first_top = top.unwrap_or(content.y);
                if f.len() > 1 {
                    // The lines step by the run's pitch where SET2 gave it one (the strut union,
                    // taller than the run's own line-height); the last line is only the run's
                    // own, so the average of the content height undercounts the drop
                    // (WRAPPED-SPAN-STRUT: 58.07 for Chrome's 59.375). A run that starts mid-line
                    // drops by its offset below the first fragment too (INLINE-MID-LINE).
                    let line_height = b.text_line_pitch.unwrap_or(content.height / f.len() as f32);
                    let below = (content.y - first_top).max(0.0);
                    *drop = drop.max(below + (f.len() as f32 - 1.0) * line_height);
                    *reach = reach.max(content.y + content.height);
                    if first_run {
                        // One `line_height` per leading empty fragment: they are forced-break
                        // lines of this run, each one pitch tall. A run whose lines differ in
                        // height (a taller inline inside one) would need the fragments' own tops.
                        let lead = f.iter().take_while(|r| r.width <= 0.0).count();
                        if lead < f.len() {
                            *skip = Some(lead as f32 * line_height);
                        }
                    }
                    frags.extend(f.into_iter().filter(|r| r.width > 0.0));
                }
            }
            // Descend through inline formatting only. A block descendant has
            // a correct border box of its own and its overflow is not part of
            // an ancestor's client rect, so unioning into it would invent a
            // too-wide rect instead of removing a too-small one.
            for c in &b.children {
                if matches!(c.box_type, BoxType::Inline | BoxType::Text(_)) {
                    collect(c, frags, drop, reach, top, skip);
                }
            }
        }

        let mut frags = Vec::new();
        let mut drop = 0.0f32;
        let mut reach = f32::NEG_INFINITY;
        let mut skip = None;
        collect(self, &mut frags, &mut drop, &mut reach, &mut None, &mut skip);
        if frags.is_empty() {
            return None;
        }

        let bb = self.dimensions.border_box();

        // RustKit does not size wrapped inlines one way. `article-typography`'s
        // `pre > code` is 16.32 tall against 152.06 of text — one fragment,
        // the case this whole function is for. But `about`'s and `new_tab`'s
        // wrapped `span`s are ALREADY as tall as their text (28.00 against
        // 28.00 of two 14px lines), i.e. their one box already spans both
        // line boxes. Stepping those down by another line is not a
        // correction, it is a second copy of a fragment the box already has,
        // and the 26-case board measured exactly that: `about` +54.00,
        // `new_tab` +10.00, `gradient-radius-only` +40.80 of geometry error
        // that nothing in the engine had got wrong.
        //
        // So the trigger is that the element's box does not REACH the text
        // inside it. When it does, there is no missing fragment and no second
        // rect to emit.
        if bb.bottom() >= reach - 0.01 {
            return None;
        }

        // An axis the fragments do not extend is copied from the border box
        // VERBATIM, not re-derived as `right - left`. Recomputing it moved
        // `pre > code`'s width by 1.5e-5px — nothing, but a second rect whose
        // unextended axes are merely almost the first one gives every reader
        // a difference to explain, and this one is avoidable.
        // An inline whose own fragment is empty (it sits at a line end, its text after a forced
        // break) is not part of Chrome's union: the rect starts at its first non-empty line and
        // spans only its fragments (SPAN-UNION-SKIPS-EMPTY).
        if bb.width <= 0.0 {
            if let Some(skip) = skip.filter(|s| *s > 0.0) {
                let left = frags.iter().map(|f| f.x).fold(f32::INFINITY, f32::min);
                let right = frags.iter().map(|f| f.right()).fold(f32::NEG_INFINITY, f32::max);
                return Some(Rect {
                    x: left,
                    y: bb.y + skip,
                    width: right - left,
                    height: bb.height + drop - skip,
                });
            }
        }

        let mut left = bb.x;
        let mut right = bb.right();
        let mut widened = false;
        for f in &frags {
            if f.x < left {
                left = f.x;
                widened = true;
            }
            if f.right() > right {
                right = f.right();
                widened = true;
            }
        }
        let (x, width) = if widened {
            (left, right - left)
        } else {
            (bb.x, bb.width)
        };
        Some(Rect {
            x,
            y: bb.y,
            width,
            height: bb.height + drop,
        })
    }


    /// Perform layout within the given containing block.
    /// Lay out this box as the root of a tree, then apply every `position:
    /// relative` offset in it (`apply_relative_offsets`). Layout's own
    /// callers lay out a child with `layout_with_definite_height`, which is
    /// the same thing without the pass, so the pass runs once per tree.
    pub fn layout(&mut self, containing_block: &Dimensions) {
        let fixed_before = FIXED_BOXES_PLACED.with(std::cell::Cell::get);
        self.layout_with_definite_height(containing_block, containing_block.content.height);
        self.apply_relative_offsets(containing_block);
        if FIXED_BOXES_PLACED.with(std::cell::Cell::get) != fixed_before {
            self.reanchor_fixed_boxes(None);
        }
    }


    /// Perform layout with an explicit definite height for percentage resolution.
    /// This is used by grid layout when re-laying out children - the containing_block
    /// is used for positioning, while definite_height is used for percentage height resolution.
    pub fn layout_with_definite_height(
        &mut self,
        containing_block: &Dimensions,
        definite_height: f32,
    ) {
        self.layout_with_percent_base(
            containing_block,
            (definite_height > 0.0).then_some(definite_height),
        );
    }

    /// `layout_with_definite_height`, keeping a DEFINITE ZERO base distinct
    /// from "no definite base" — a bare `f32` collapses the two onto 0 and
    /// sends the zero case to the viewport fallback.
    pub(crate) fn layout_with_percent_base(
        &mut self,
        containing_block: &Dimensions,
        definite_height: Option<f32>,
    ) {
        incremental::count_visit();
        count_layout_visit();
        self.children_laid_at = None;
        match &self.box_type {
            BoxType::Block | BoxType::AnonymousBlock => {
                // Check for flex or grid container
                if self.style.display.is_flex() {
                    self.layout_block_with_definite_height(containing_block, definite_height);
                    // Flex layout is applied to children. No containing
                    // block goes over: on this path `containing_block` is
                    // often the STATIC-POSITION STAND-IN (its height is the
                    // parent's flow cursor), and treating that as a real
                    // containing block sizes an `inset: 0` overlay under an
                    // auto-height parent to the cursor. `reanchor_absolute`
                    // is the one place that always holds the real box.
                    flex::layout_flex_container(self, &self.dimensions.clone());
                } else if self.style.display.is_grid() {
                    self.layout_block_with_definite_height(containing_block, definite_height);
                    // Grid layout is applied to children, at the height a
                    // percentage resolved to in the pass above (recorded as
                    // the base its children were laid out against).
                    grid::layout_grid_container_at_percent_height(
                        self,
                        self.dimensions.content.width,
                        self.dimensions.content.height,
                        self.children_laid_at.map(|(_, h)| h),
                    );
                } else {
                    self.layout_block_with_definite_height(containing_block, definite_height);
                }
            }
            BoxType::Inline => {
                // Inline boxes: position at containing block's current content area
                self.layout_inline(containing_block);
            }
            BoxType::Text(text) => {
                // Text boxes: calculate dimensions based on text content
                self.layout_text(text.clone(), containing_block);
            }
            BoxType::Image {
                natural_width,
                natural_height,
                ..
            } => {
                // Replaced element: use intrinsic dimensions or explicit sizing
                self.layout_image_in(
                    *natural_width,
                    *natural_height,
                    containing_block,
                    definite_height,
                );
            }
            BoxType::FormControl(ref control) => {
                // Form controls are replaced elements with intrinsic sizing
                self.layout_form_control(control.clone(), containing_block, definite_height);
            }
            BoxType::LineBreak => {
                // Zero-size marker; the parent's inline flow closes the line.
                self.dimensions.content = Rect::new(
                    containing_block.content.x,
                    containing_block.content.y + containing_block.content.height,
                    0.0,
                    0.0,
                );
            }
        }

        // Apply positioning offsets after normal layout
        self.apply_position_offsets(containing_block);
        // This box is final: anchor its abspos children to its padding box.
        self.reanchor_absolute_children();
    }


    /// Set viewport dimensions for this box and all children.
    pub fn set_viewport(&mut self, width: f32, height: f32) {
        self.viewport = (width, height);
        for child in &mut self.children {
            child.set_viewport(width, height);
        }
    }

}




#[cfg(test)]
mod paint_list_tests;
#[cfg(test)]
mod inline_float_tests;
#[cfg(test)]
mod layout_core_tests;
#[cfg(test)]
mod hit_stack_tests;
#[cfg(test)]
mod object_fit_default_tests;
#[cfg(test)]
mod object_fit_paint_quad_tests;
#[cfg(test)]
mod w3_zero_width_wrap_tests;
#[cfg(test)]
mod inline_fragment_union_tests;
#[cfg(test)]
mod border_radius_emit_tests;
#[cfg(test)]
mod seam_kern_tests;
#[cfg(test)]
mod mask_paint_tests;
#[cfg(test)]
mod overlay_hit_tests;

thread_local! {
    /// Boxes laid out on this thread since the last [`take_layout_visits`]: one per call of
    /// `layout_with_collapse_in` or `layout_with_percent_base`. A box laid out k times in one pass
    /// counts k, so `visits / boxes` is the pass's re-layout multiplicity (LAT21: walmart ran
    /// ~160 visits per box).
    static LAYOUT_VISITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
pub(crate) fn count_layout_visit() {
    LAYOUT_VISITS.with(|n| n.set(n.get() + 1));
}

std::thread_local! {
    /// Calls of `collapses_through` and `holds_float` on this thread: the margin-collapse walk's work
    /// (a deep chain of blocks once made it grow with the fourth power of the depth).
    static MARGIN_WALKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
pub(crate) fn count_margin_walk() {
    MARGIN_WALKS.with(|n| n.set(n.get() + 1));
}

/// Calls of the margin-collapse walk (`collapses_through`, `holds_float`) on this thread so far.
pub fn margin_walks() -> u64 {
    MARGIN_WALKS.with(|n| n.get())
}

/// The number of box layouts on this thread since the last call, and a fresh count.
pub fn take_layout_visits() -> u64 {
    LAYOUT_VISITS.with(|n| n.replace(0))
}

thread_local! {
    /// Flex containers laid out on this thread since the last [`take_flex_layouts`] (FLEX-MEMO):
    /// each run of the flex algorithm counts one; a layout the memo restores does not.
    static FLEX_LAYOUTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
pub(crate) fn count_flex_layout() {
    FLEX_LAYOUTS.with(|n| n.set(n.get() + 1));
}

/// The number of flex-container layouts on this thread since the last call, and a fresh count.
pub fn take_flex_layouts() -> u64 {
    FLEX_LAYOUTS.with(|n| n.replace(0))
}
