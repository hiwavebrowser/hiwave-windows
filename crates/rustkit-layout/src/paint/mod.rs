mod background;
mod border_outline;
mod clip;
mod command;
mod form;
mod text;

pub use background::background_tiles;
pub use clip::{clip_gradient_polygon, clip_polygon, clip_vector_command, path_contains};
pub(crate) use clip::{parse_length, ShapeClip};
#[cfg(test)]
pub(crate) use border_outline::border_dash_pattern;
pub use command::{
    BackgroundRepeat, BackgroundSize, BorderRadius, CornerRadius, DisplayCommand, ImageDrawRect,
    ObjectFit, TextDecorationStyleValue, tint_mask_commands,
};
use border_outline::{
    at_least, inset, outline_box, outline_dashes, outline_ring, shrunk, three_d_colors,
};
use crate::{
    filter_color_matrix, filter_steps, panel, retained_text, scroll, BoxType, LayoutBox,
    PaintCommands, Position, Rect,
};
use rustkit_css::{Float, Length};
use std::collections::HashMap;

/// One box's outline, built and waiting to be painted.
///
/// Chromium paints the outlines of the normal-flow boxes of a paint layer
/// after all their content (a later block's background goes under an earlier
/// block's outline), children before parents and siblings in order, and
/// before the layer's positioned children. A box that paints as one unit
/// (positioned, floated, inline-block, a flex or grid item, or an effect's
/// group) is that layer for what is inside it. The clips the box was under
/// have closed by then, so they ride along to be opened again.
#[derive(Debug, Clone)]
struct PendingOutline {
    clips: Vec<(Rect, BorderRadius, (f32, f32))>,
    commands: Vec<DisplayCommand>,
}

/// The layout generation a display list keeps paint orders under (`DisplayList::stack_gen`). Printed as
/// `_`: two lists of the same commands print the same whichever layout generation built them.
#[derive(Clone, Copy)]
struct ListGen(u64);

impl std::fmt::Debug for ListGen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("_")
    }
}

/// A display list of paint commands.
#[derive(Debug, Clone)]
pub struct DisplayList {
    pub(crate) retained_text: retained_text::RetainedText,
    pub(crate) backgrounds: retained_text::BackgroundSlots,
    /// In document coordinates, for a page that is not scrolled. Whatever
    /// draws a scrolled page draws this same list with the renderer's
    /// scroll offset set (`Renderer::set_scroll_offset`), which moves the
    /// list and holds the `PushViewportFixed` runs still; a point is
    /// tested with `LayoutBox::hit_test_scrolled`.
    pub commands: PaintCommands,
    pub(crate) panels: Vec<panel::Slot>,
    /// Root element font size for rem unit calculations
    root_font_size: f32,
    /// Tree depth of the box being rendered (root = 0). The root's overflow
    /// propagates to the viewport, so the root box itself never clips.
    depth: u32,
    /// Whether the ROOT box's overflow is `visible`. When it is, `body`'s
    /// overflow propagates to the viewport instead (CSS 2.1 §11.1.1 /
    /// css-overflow-3 §3.3) and body does not clip either.
    root_overflow_visible: bool,
    /// Overflow clips pushed by NON-positioned boxes since the nearest
    /// positioned ancestor, outermost first. `overflow` only clips descendants
    /// whose containing block is the clipping box or lies inside it; an
    /// absolutely positioned box whose containing block is ABOVE a static
    /// clipper is not clipped by it (css-overflow-3 §3.1 — the classic
    /// dropdown escaping an `overflow: hidden` wrapper). Such a box pops
    /// exactly these clips before painting and re-pushes them after. The
    /// third field is the box's element scroll, a translate pushed just inside
    /// the clip: the same box's scroll is escaped with its clip.
    escapable_clips: Vec<(Rect, BorderRadius, (f32, f32))>,
    /// Outlines of boxes in normal flow, waiting for the outline phase of
    /// the box that paints them (see [`PendingOutline`]).
    pending_outlines: Vec<PendingOutline>,
    /// Whether the box about to be painted is a flex or grid item.
    painting_item: bool,
    /// The sum of the element scroll translates open at the box being
    /// painted. A fixed box takes it back: no element scroll moves it.
    open_element_scroll: (f32, f32),
    /// Whether the box being painted is inside a `PushViewportFixed` run.
    in_viewport_fixed: bool,
    /// `(lifts, reached)` for the next box `render_stacking_context` paints (`LayoutBox::stack_entries`);
    /// a root starts as a stacking context.
    next_stacking: (bool, bool),
    /// The next box `render_stacking_context` paints was lifted past the box that holds it
    /// (`StackEntry::held_on_path`): an absolute one keeps the clips above instead of escaping them.
    next_keeps_clips: bool,
    /// The generation of the layout root this list is built from (`LayoutBox::stack_gen`): each box's
    /// paint order is kept for the hit test under it. 0: not kept.
    stack_gen: ListGen,
    /// How many ancestors of the box being painted have a `transform` or
    /// otherwise hold fixed boxes (`LayoutBox::holds_fixed_boxes`). Such a
    /// box is the containing block of the fixed boxes inside it
    /// (css-transforms-1 §3), so those move with it and with the page.
    transformed_ancestors: u32,
    /// `text-overflow: ellipsis` scope of the nearest block container being
    /// painted (css-overflow-3 §5.1). Inline boxes, anonymous blocks and
    /// text runs paint inside it; a nested block container replaces it with
    /// its own (or none) for the duration of its subtree.
    ellipsis: Option<EllipsisScope>,
    /// The document selection to paint, by DOM text node: the selected
    /// characters `[start, end)` of each node's white-space-collapsed text
    /// (see [`TextSource`]). Empty when nothing is selected.
    text_selection: HashMap<usize, (usize, usize)>,
    /// The caret of a focused contenteditable host: a DOM text node and a
    /// collapsed character offset in it, painted as a `Caret` in the run
    /// that has that character.
    text_caret: Option<(usize, usize)>,
}

/// One block container's `text-overflow: ellipsis` state while its subtree
/// paints.
#[derive(Debug, Clone)]
struct EllipsisScope {
    /// End edge of the block's CONTENT box — the line box edge the
    /// ellipsis sits against. (The clip is at the padding edge; the
    /// ellipsis is not: css-overflow-3 §5.1 places it "at the end of the
    /// line box".)
    limit_x: f32,
    /// Line boxes (keyed by top) that already carry an ellipsis. Runs paint
    /// in inline order, so every run reaching a cut line AFTER the cut is
    /// past the ellipsis and does not paint — judged by order, not by x:
    /// a nowrap run's laid-out width is clamped to its container, so the
    /// sibling after an overflowing `<span>` is placed at the clamped end,
    /// short of where its content really is (repro: `Inline <b>bold run
    /// that overflows</b> the box` painted " th…" over the span's
    /// ellipsis when x decided).
    lines: Vec<f32>,
}

/// What `text-overflow` does to one painted run.
#[derive(Debug, Clone, PartialEq)]
enum TextOverflowCut {
    /// Fits (or cannot be measured): paint as laid out.
    Keep,
    /// Starts at or past an ellipsis already painted on this line.
    Hide,
    /// Cut so that `…` fits inside the block's content edge.
    Cut {
        text: String,
        advances: Vec<f32>,
        width: f32,
    },
}

impl EllipsisScope {
    /// css-overflow-3 §5.1 for one run painted at (`x`, line top
    /// `line_top`) with per-char `advances`: a run ending past the block's
    /// content edge is cut so that `…` (advance `ellipsis_advance`) fits;
    /// if not even the ellipsis fits, the ellipsis alone is painted (the
    /// clip cuts it — the spec says clip the ellipsis, not skip it). A run
    /// that fits is kept; a run reaching a line that already carries an
    /// ellipsis is hidden.
    fn cut(
        &mut self,
        text: &str,
        x: f32,
        line_top: f32,
        advances: &[f32],
        ellipsis_advance: f32,
    ) -> TextOverflowCut {
        const EPS: f32 = 0.01;
        if self.lines.iter().any(|&top| (top - line_top).abs() < 0.5) {
            return TextOverflowCut::Hide;
        }
        let total: f32 = advances.iter().sum();
        if x + total <= self.limit_x + EPS {
            return TextOverflowCut::Keep;
        }
        let available = self.limit_x - x - ellipsis_advance;
        let mut kept = 0usize;
        let mut kept_width = 0.0f32;
        for &adv in advances {
            if kept_width + adv > available + EPS {
                break;
            }
            kept_width += adv;
            kept += 1;
        }
        let mut cut: String = text.chars().take(kept).collect();
        cut.push('\u{2026}');
        let mut cut_advances: Vec<f32> = advances[..kept].to_vec();
        cut_advances.push(ellipsis_advance);
        self.lines.push(line_top);
        TextOverflowCut::Cut {
            text: cut,
            advances: cut_advances,
            width: kept_width + ellipsis_advance,
        }
    }
}

impl Default for DisplayList {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayList {
    /// Create an empty display list.
    pub fn new() -> Self {
        Self {
            retained_text: Default::default(),
            backgrounds: Default::default(),
            commands: PaintCommands::default(),
            panels: Vec::new(),
            root_font_size: 16.0,
            depth: 0,
            root_overflow_visible: true,
            escapable_clips: Vec::new(),
            pending_outlines: Vec::new(),
            painting_item: false,
            open_element_scroll: (0.0, 0.0),
            in_viewport_fixed: false,
            next_stacking: (true, false),
            next_keeps_clips: false,
            stack_gen: ListGen(0),
            transformed_ancestors: 0,
            ellipsis: None,
            text_selection: HashMap::new(),
            text_caret: None,
        }
    }

    fn for_root(root: &LayoutBox) -> Self {
        // ROOT-REM: `rem` is the root element's computed font-size. The layout root is the
        // anonymous viewport box, not <html>; the engine publishes <html>'s size.
        let root_font_size = rustkit_css::root_font_px();
        DisplayList {
            retained_text: Default::default(),
            backgrounds: Default::default(),
            commands: PaintCommands::default(),
            panels: Vec::new(),
            root_font_size,
            depth: 0,
            root_overflow_visible: root.style.overflow_x == rustkit_css::Overflow::Visible
                && root.style.overflow_y == rustkit_css::Overflow::Visible,
            escapable_clips: Vec::new(),
            pending_outlines: Vec::new(),
            painting_item: false,
            open_element_scroll: (0.0, 0.0),
            in_viewport_fixed: false,
            next_stacking: (true, false),
            next_keeps_clips: false,
            stack_gen: ListGen(root.tree_gen()),
            transformed_ancestors: 0,
            ellipsis: None,
            text_selection: HashMap::new(),
            text_caret: None,
        }
    }

    /// Build display list from a layout box with proper stacking order.
    pub fn build(root: &LayoutBox) -> Self {
        let mut list = DisplayList::for_root(root);
        list.render_stacking_context(root, 0, &mut 0);
        list
    }

    /// [`Self::build`], with the document selection painted behind the
    /// selected characters of each text run, in [`SELECTION_COLOR`]: one
    /// rect per line of each run, the height of the line box. `selection`
    /// is by DOM text node, in collapsed characters (see `text_selection`).
    /// `caret` is an editing caret to paint (see `text_caret`).
    pub fn build_with_selection(
        root: &LayoutBox,
        selection: HashMap<usize, (usize, usize)>,
        caret: Option<(usize, usize)>,
    ) -> Self {
        let mut list = DisplayList::for_root(root);
        list.text_selection = selection;
        list.text_caret = caret;
        list.render_stacking_context(root, 0, &mut 0);
        list
    }

    /// Build for a view replacing its last published list. The previous
    /// list may still be on screen and stays immutable throughout.
    pub fn build_replacing(
        root: &LayoutBox,
        selection: HashMap<usize, (usize, usize)>,
        caret: Option<(usize, usize)>,
        previous: Option<std::sync::Arc<Self>>,
    ) -> Self {
        let mut list = Self::for_root(root);
        if selection.is_empty() && caret.is_none() && !paint0_probe() {
            if crate::text::pass_memo_mode() == crate::text::PassMemoMode::On {
                list.retained_text.begin(previous);
            }
            list.backgrounds.begin();
        }
        list.text_selection = selection;
        list.text_caret = caret;
        list.render_stacking_context(root, 0, &mut 0);
        list.retained_text.finish();
        list.backgrounds.original_len = list.commands.len();
        list
    }

    /// The selected characters `[start, end)` of a text run, from the
    /// document selection and the run's sources. Sorted, not merged.
    fn run_selection(&self, layout_box: &LayoutBox) -> Vec<(usize, usize)> {
        if self.text_selection.is_empty() {
            return Vec::new();
        }
        layout_box
            .text_sources
            .iter()
            .filter_map(|src| {
                let &(start, end) = self.text_selection.get(&src.node)?;
                let from = start.max(src.skip);
                let to = end.min(src.skip + src.len);
                (from < to).then(|| (src.at + from - src.skip, src.at + to - src.skip))
            })
            .collect()
    }

    /// Build display list from a layout box with scroll state applied.
    ///
    /// This updates sticky positions based on the scroll state before building
    /// the display list. Use this when the scroll position has changed and
    /// sticky elements need to be repositioned.
    pub fn build_with_scroll(
        root: &mut LayoutBox,
        scroll_x: f32,
        scroll_y: f32,
        viewport: Rect,
    ) -> Self {
        // Update sticky positions based on scroll
        root.update_sticky_positions(scroll_x, scroll_y, viewport);

        // Build the display list
        let mut list = DisplayList::for_root(root);
        list.render_stacking_context(root, 0, &mut 0);
        list
    }

    /// Render a stacking context with proper z-ordering.
    fn render_stacking_context(&mut self, layout_box: &LayoutBox, parent_z: i32, layer: &mut u32) {
        let (lifts, reached) = std::mem::replace(&mut self.next_stacking, (true, false));
        let keeps_clips = std::mem::take(&mut self.next_keeps_clips);
        // `opacity` fades the box and its whole subtree as one group, and
        // at 0 the group paints nothing (it still takes its space and its
        // hits). Until 2026-10-08 only the image command carried it, so a
        // `div` at `opacity: 0` painted solid: google.com's search box
        // glow and every hover overlay that waits at 0.
        let opacity = Self::group_opacity(layout_box);
        if opacity <= 0.0 {
            return;
        }

        let z_index = if layout_box.position != Position::Static {
            layout_box.z_index
        } else {
            parent_z
        };

        // A positioned box is the containing block for the absolutely
        // positioned boxes inside it, so clips pushed by static boxes ABOVE it
        // are not escapable from within its subtree: scope them out for the
        // duration. An absolutely/fixed positioned box additionally escapes
        // those clips itself — its containing block is above them.
        //
        // "Positioned" is read from the COMPUTED STYLE, not `LayoutBox::position`:
        // the engine deliberately transfers `position: relative` as
        // `Position::Static` (its paint-side stacking path is not ready for
        // relative boxes), but a relative box is still the containing block of
        // its absolute children — image-gallery's `.gallery-item { position:
        // relative; overflow: hidden }` must keep its `.image-overlay` inside
        // the clip. `LayoutBox::position` alone would let the overlay escape.
        // A `clip-path` clips every descendant, positioned or not, so the
        // clips above it are scoped out of its subtree like a positioned
        // box's: an absolute descendant popping them would pop this one.
        let shape_clip = self.clip_path_clip(layout_box);
        let rect_clip = self.clip_rect_clip(layout_box);
        // A box that holds fixed boxes (a transform, a filter, ...) is the containing block of the absolute
        // and fixed boxes inside it too, so it scopes the clips above out as a positioned box does.
        let positioned = layout_box.position != Position::Static
            || layout_box.style.position != rustkit_css::Position::Static
            || shape_clip.is_some()
            || layout_box.holds_fixed_boxes();
        // A box lifted to its stacking context's list past the box that holds it (its containing block
        // is inside the context) is painted from the context's loop, so that holder never scoped the
        // context's clips out: the box keeps them, as it would under the holder (R2 HIGH 5 on #1151).
        let escapes = match layout_box.position {
            Position::Absolute => !keeps_clips,
            Position::Fixed => true,
            _ => false,
        };
        // A held box (lifted past the box that holds the absolute boxes under it) scopes them out too,
        // whatever it is: an opacity layer lifted from under a relative box keeps that box's absolute
        // children inside the context's clips (R3 HIGH 7 on #1151).
        let outer_escapable = if positioned || keeps_clips {
            let outer = std::mem::take(&mut self.escapable_clips);
            if escapes {
                for &(_, _, scroll) in outer.iter().rev() {
                    self.close_element_scroll(scroll);
                    self.commands.push(DisplayCommand::PopClip);
                }
            }
            Some(outer)
        } else {
            None
        };

        // A fixed box is held against the page's scroll with everything
        // it paints. The run opens after the clips it escapes are popped
        // and closes before they are pushed again: those belong to boxes
        // that scroll.
        let viewport_fixed = layout_box.position == Position::Fixed
            && !self.in_viewport_fixed
            && self.transformed_ancestors == 0;
        if viewport_fixed {
            self.in_viewport_fixed = true;
            self.commands.push(DisplayCommand::PushViewportFixed);
        }
        // A fixed box under a positioned scroller is still inside that
        // scroller's translate: undo it, for this box's subtree.
        let held_from_element_scroll = (layout_box.position == Position::Fixed
            && self.transformed_ancestors == 0
            && self.open_element_scroll != (0.0, 0.0))
            .then_some(self.open_element_scroll);
        if let Some((x, y)) = held_from_element_scroll {
            self.commands.push(Self::translate(x, y));
            self.open_element_scroll = (0.0, 0.0);
        }

        // A sticky box moves with everything it paints. What is under a
        // scroller is known now, and this list is built again when it scrolls;
        // what is under the window waits for the frame. In `open_element_scroll`
        // too, so a fixed box inside undoes it.
        let sticky_rule = layout_box.sticky_rule.get();
        let window_sticky = sticky_rule.filter(|rule| rule.port == rustkit_css::StickyPort::Window);
        let sticky_scroll = if sticky_rule.is_some() && window_sticky.is_none() {
            let (x, y) = layout_box.sticky_shift.get();
            (-x, -y)
        } else {
            (0.0, 0.0)
        };
        if let Some(rule) = window_sticky {
            self.commands.push(DisplayCommand::PushWindowSticky(rule));
        }
        self.open_scroll_of(sticky_scroll);

        // Check if this creates a new stacking context
        let creates_context = layout_box
            .stacking_context
            .as_ref()
            .map(|ctx| ctx.creates_context)
            .unwrap_or(false);

        if creates_context {
            self.commands.push(DisplayCommand::PushStackingContext {
                z_index,
                rect: layout_box.dimensions.border_box(),
            });
        }

        let fades = opacity < 1.0;
        if fades {
            self.commands.push(DisplayCommand::PushOpacity(opacity));
        }

        // `filter` applies before opacity (Filter Effects 1 §5), so its
        // group sits inside the opacity scope.
        //
        // TODO(filter blur/drop-shadow): the filter group is opened outside
        // the transform and the `clip-path` clip below, so today the clip
        // runs on the content first and the filter after. For the colour
        // matrices supported now that paints the same as Chrome, which
        // filters first and then clips (filter -> clip -> mask -> opacity,
        // in the element's transformed space), because a matrix is per
        // pixel. Once `blur()` or `drop-shadow()` paint, the clip must wrap
        // the filter: they bleed past the box, and Chrome clips that bleed
        // away. Pinned by
        // `rustkit_engine::filter_pins::filter_with_clip_path_clips_inside_the_filter_group`.
        let filter_matrix = if layout_box.style.filter.is_empty() {
            None
        } else {
            filter_color_matrix(&layout_box.style.filter)
        };
        if let Some(matrix) = filter_matrix {
            self.commands.push(DisplayCommand::PushFilter(matrix));
        }

        // Check if this box has a transform
        let transform = layout_box.style.effective_transform();
        let has_transform = !transform.is_identity();
        // Counted with the transformed ancestors: the fixed boxes under a
        // box that holds them move with the page too.
        let holds_fixed = !has_transform && layout_box.holds_fixed_boxes();
        if holds_fixed {
            self.transformed_ancestors += 1;
        }
        if has_transform {
            let border_box = layout_box.dimensions.border_box();
            // Compute transform matrix
            let matrix = transform.to_matrix(border_box.width, border_box.height);
            // Compute origin in absolute coordinates
            let origin_x = border_box.x
                + layout_box
                    .style
                    .transform_origin
                    .x
                    .to_px(16.0, rustkit_css::root_font_px(), border_box.width);
            let origin_y = border_box.y
                + layout_box
                    .style
                    .transform_origin
                    .y
                    .to_px(16.0, rustkit_css::root_font_px(), border_box.height);
            self.commands.push(DisplayCommand::PushTransform {
                matrix,
                origin: (origin_x, origin_y),
            });
            self.transformed_ancestors += 1;
        }

        // `clip-path` clips the box's own painting too, so it opens before
        // the box's content, inside its transform, and closes after its
        // subtree. The legacy `clip` rect is applied the same way, outside it.
        if let Some(rect) = rect_clip {
            self.commands.push(DisplayCommand::PushClip(rect));
        }
        match &shape_clip {
            Some(ShapeClip::Rounded(rect, radius)) if radius.is_zero() => {
                self.commands.push(DisplayCommand::PushClip(*rect));
            }
            Some(ShapeClip::Rounded(rect, radius)) => {
                self.commands.push(DisplayCommand::PushClipRounded { rect: *rect, radius: *radius });
            }
            Some(ShapeClip::Path { bounds, contours, even_odd }) => {
                self.commands.push(DisplayCommand::PushClipPath {
                    rect: *bounds,
                    contours: contours.clone(),
                    even_odd: *even_odd,
                });
            }
            None => {}
        }

        // Outlines (see `PendingOutline`). Taken here: the clips this box
        // pushes for its children do not clip its own outline.
        let is_item = std::mem::take(&mut self.painting_item);
        let paints_as_unit = self.depth == 0
            || positioned
            || creates_context
            || fades
            || filter_matrix.is_some()
            || has_transform
            || is_item
            || layout_box.float != Float::None
            || matches!(
                layout_box.style.display,
                rustkit_css::Display::InlineBlock
                    | rustkit_css::Display::InlineFlex
                    | rustkit_css::Display::InlineGrid
            );
        let outer_outlines = paints_as_unit.then(|| std::mem::take(&mut self.pending_outlines));
        let mut own_outline = Some(self.outline_commands(layout_box))
            .filter(|commands| !commands.is_empty())
            .map(|commands| PendingOutline { clips: self.escapable_clips.clone(), commands });

        // `backdrop-filter`: the content behind the box is filtered within
        // its border box before the box paints over it.
        self.backdrop_filter(layout_box, fades as u8 + filter_matrix.is_some() as u8);

        // Render this box
        self.render_box_content(layout_box);

        // A block container starts (or ends) the `text-overflow: ellipsis`
        // scope its line boxes paint under; restored after its subtree.
        let outer_ellipsis = self.enter_ellipsis_scope(layout_box);

        // A box that clips its overflow clips its DESCENDANTS to its padding
        // box (rounded when it has a radius). Pushed after the box's own
        // content — the background rounds itself via BorderRadius on its own
        // commands and must not be clipped twice — and popped after every
        // child. Positioned children are inside the clip too, EXCEPT an
        // absolutely positioned descendant whose containing block is above a
        // static clipper: that one escapes via `escapable_clips` when it is
        // rendered (see the top of this function).
        //
        // An element scroller's scroll is a translate just inside its clip:
        // the clip stays with the box and everything under it moves, as the
        // page's own scroll is one translate around the list.
        let overflow_clip = self.overflow_clip(layout_box);
        let element_scroll = layout_box.element_scroll.get();
        let mut panel_start = None;
        if let Some((rect, radius)) = overflow_clip {
            if radius.is_zero() {
                self.commands.push(DisplayCommand::PushClip(rect));
            } else {
                self.commands
                    .push(DisplayCommand::PushClipRounded { rect, radius });
            }
            if layout_box.is_element_scroller() && self.panels.len() < panel::MAX_PANELS {
                panel_start = Some(self.commands.len());
            }
            self.open_scroll_of(element_scroll);
            if !positioned {
                self.escapable_clips.push((rect, radius, element_scroll));
            }
        }
        self.depth += 1;

        // Children in paint order, the positioned boxes and stacking contexts inside its non-context
        // children taken in when this box is a stacking context (`LayoutBox::stack_entries`, which the
        // hit test reads too, so the picture and the hit agree).
        *layer += layout_box.children.len() as u32;
        let items_paint_as_units = matches!(
            layout_box.style.display,
            rustkit_css::Display::Flex
                | rustkit_css::Display::InlineFlex
                | rustkit_css::Display::Grid
                | rustkit_css::Display::InlineGrid
        );
        // No sorting or child order allocation for a single ordinary
        // text leaf. The parent's clip, ellipsis and scroll are open.
        // Hit testing can still compute an order on demand.
        let (negative_z, normal_flow, positive_z) = match layout_box.children.as_slice() {
            [] => Default::default(),
            [child] if Self::plain_text_leaf(child) => {
                self.render_box_content(child);
                Default::default()
            }
            // The enclosing context already lifted positioned children
            // and nested contexts. Without floats, the rest are precisely
            // the normal-flow entries of stack_entries, in child order.
            children if reached && !lifts && children.iter().all(|c| c.float == Float::None) => {
                self.render_reached_children(layout_box, z_index, layer, items_paint_as_units);
                Default::default()
            }
            _ => {
                let order = layout_box.paint_stack_order(self.stack_gen.0, lifts, reached);
                order.entries(&order.boxes(layout_box))
            }
        };
        let passes_lift = lifts || reached;

        // A positioned box with a clip does not list it in `escapable_clips`.
        let unlisted_clip = overflow_clip.filter(|_| positioned);

        // Render in correct order:
        // 1. Negative z-index layers
        for entry in &negative_z {
            self.next_stacking = entry.child_flags(passes_lift);
            self.next_keeps_clips = entry.held_on_path;
            self.painting_item = items_paint_as_units && !entry.lifted;
            self.render_stacking_context(entry.b, z_index, layer);
        }

        // 2. In-flow content
        for entry in &normal_flow {
            self.next_stacking = entry.child_flags(passes_lift);
            self.next_keeps_clips = entry.held_on_path;
            self.painting_item = items_paint_as_units;
            self.render_stacking_context(entry.b, z_index, layer);
        }

        // 3. Floats, then the z-index 0 and positive layers. Those paint over the outlines so far.
        for entry in &positive_z {
            if entry.positioned_like {
                self.flush_outlines(own_outline.take(), unlisted_clip, element_scroll);
            }
            self.next_stacking = entry.child_flags(passes_lift);
            self.next_keeps_clips = entry.held_on_path;
            self.painting_item = items_paint_as_units && !entry.lifted;
            self.render_stacking_context(entry.b, z_index, layer);
        }

        if let Some(outer) = outer_outlines {
            self.flush_outlines(own_outline.take(), unlisted_clip, element_scroll);
            self.pending_outlines = outer;
        } else if let Some(own) = own_outline.take() {
            self.pending_outlines.push(own);
        }

        self.depth -= 1;
        if overflow_clip.is_some() {
            self.close_element_scroll(element_scroll);
            self.commands.push(DisplayCommand::PopClip);
            if !positioned {
                self.escapable_clips.pop();
            }
        }
        // CH2.E7: a scroller's styled scrollbars, over its content, in the
        // border box but outside the padding-box clip.
        let before_bars = self.commands.len();
        self.commands.extend(scroll::scrollbar_commands(layout_box));
        // Checked again here: a slot is pushed when its scroller closes, and the inner of two nested
        // scrollers closes first. With 127 slots taken, both open under the cap; the inner closes into
        // the 128th and the outer, closing last, finds the list full and gets no slot (a change to the
        // outer is a full build). Checked only at open, the outer recorded a 129th.
        if let Some(start) = panel_start.filter(|_| self.panels.len() < panel::MAX_PANELS) {
            self.panels.push(panel::Slot {
                node: layout_box.node_id.unwrap(),
                start,
                close: before_bars - 1,
                end: self.commands.len(),
                offset: element_scroll,
            });
        }
        if let Some(outer) = outer_ellipsis {
            self.ellipsis = outer;
        }
        if shape_clip.is_some() {
            self.commands.push(DisplayCommand::PopClip);
        }
        if rect_clip.is_some() {
            self.commands.push(DisplayCommand::PopClip);
        }

        // Pop transform if we pushed one
        if has_transform {
            self.commands.push(DisplayCommand::PopTransform);
            self.transformed_ancestors -= 1;
        }
        if holds_fixed {
            self.transformed_ancestors -= 1;
        }

        if filter_matrix.is_some() {
            self.commands.push(DisplayCommand::PopFilter);
        }

        if fades {
            self.commands.push(DisplayCommand::PopOpacity);
        }

        if creates_context {
            self.commands.push(DisplayCommand::PopStackingContext);
        }

        self.close_element_scroll(sticky_scroll);
        if window_sticky.is_some() {
            self.commands.push(DisplayCommand::PopWindowSticky);
        }

        if let Some(open) = held_from_element_scroll {
            self.commands.push(DisplayCommand::PopTransform);
            self.open_element_scroll = open;
        }

        if viewport_fixed {
            self.commands.push(DisplayCommand::PopViewportFixed);
            self.in_viewport_fixed = false;
        }

        // Restore the clips this box's subtree was scoped out of; an escaping
        // box re-pushes the ones it popped so its later siblings are clipped
        // exactly as before.
        if let Some(outer) = outer_escapable {
            if escapes {
                for &(rect, radius, scroll) in &outer {
                    if radius.is_zero() {
                        self.commands.push(DisplayCommand::PushClip(rect));
                    } else {
                        self.commands
                            .push(DisplayCommand::PushClipRounded { rect, radius });
                    }
                    self.open_scroll_of(scroll);
                }
            }
            self.escapable_clips = outer;
        }
    }

    /// Paint children in flow once an enclosing stacking context has
    /// collected the positioned descendants and nested contexts. Ordinary
    /// inline wrappers keep the same clip, ellipsis and outline scopes, so
    /// they can paint their own content and continue this walk directly.
    fn render_reached_children(&mut self, parent: &LayoutBox, z_index: i32, layer: &mut u32, items: bool) {
        for child in &parent.children {
            if Self::plain_text_leaf(child) {
                self.render_box_content(child);
                continue;
            }
            if parent.child_paint_z(child).is_some() || parent.child_forms_stacking_context(child) {
                continue;
            }
            let reached = !child.clips_for_stacking();
            // child_forms_stacking_context already excludes transforms,
            // filters and opacity. A named animation can still settle faded.
            if reached && !items
                && matches!(child.box_type, BoxType::Inline)
                && child.style.display == rustkit_css::Display::Inline
                && child.style.position == rustkit_css::Position::Static
                && child.style.overflow_x == rustkit_css::Overflow::Visible
                && child.style.overflow_y == rustkit_css::Overflow::Visible
                && child.stacking_context.is_none()
                && child.sticky_rule.get().is_none()
                && child.style.backdrop_filter.is_empty()
                && child.style.outline.style == rustkit_css::OutlineStyle::None
                && Self::group_opacity(child) == 1.0
                && child.children.iter().all(|c| c.float == Float::None)
            {
                self.render_box_content(child);
                self.depth += 1;
                *layer += child.children.len() as u32;
                self.render_reached_children(child, z_index, layer, false);
                self.depth -= 1;
            } else {
                self.next_stacking = (false, reached);
                self.next_keeps_clips = false;
                self.painting_item = items;
                self.render_stacking_context(child, z_index, layer);
            }
        }
    }

    /// Paint the waiting outlines and then the box's own, each under the
    /// clips it was found under. `unlisted_clip` is the box's own clip when
    /// `escapable_clips` does not list it: the box's own outline goes outside.
    fn flush_outlines(
        &mut self,
        own: Option<PendingOutline>,
        unlisted_clip: Option<(Rect, BorderRadius)>,
        own_scroll: (f32, f32),
    ) {
        for outline in std::mem::take(&mut self.pending_outlines) {
            self.paint_outline_under_its_clips(outline);
        }
        let Some(own) = own else { return };
        if let Some((rect, radius)) = unlisted_clip {
            self.close_element_scroll(own_scroll);
            self.commands.push(DisplayCommand::PopClip);
            self.commands.extend(own.commands);
            self.push_clip(rect, radius);
            self.open_scroll_of(own_scroll);
        } else {
            self.paint_outline_under_its_clips(own);
        }
    }

    fn push_clip(&mut self, rect: Rect, radius: BorderRadius) {
        if radius.is_zero() {
            self.commands.push(DisplayCommand::PushClip(rect));
        } else {
            self.commands.push(DisplayCommand::PushClipRounded { rect, radius });
        }
    }

    /// Close the clips open now that the outline was not under, open the
    /// ones it was under, paint it, and put everything back.
    fn paint_outline_under_its_clips(&mut self, outline: PendingOutline) {
        let same = |a: &(Rect, BorderRadius, (f32, f32)), b: &(Rect, BorderRadius, (f32, f32))| {
            (a.0.x, a.0.y, a.0.width, a.0.height) == (b.0.x, b.0.y, b.0.width, b.0.height)
                && a.1 == b.1
                && a.2 == b.2
        };
        let open = self.escapable_clips.clone();
        let shared = open.iter().zip(&outline.clips).take_while(|(a, b)| same(a, b)).count();
        for &(_, _, scroll) in open[shared..].iter().rev() {
            self.close_element_scroll(scroll);
            self.commands.push(DisplayCommand::PopClip);
        }
        for &(rect, radius, scroll) in &outline.clips[shared..] {
            self.push_clip(rect, radius);
            self.open_scroll_of(scroll);
        }
        self.commands.extend(outline.commands);
        for &(_, _, scroll) in outline.clips[shared..].iter().rev() {
            self.close_element_scroll(scroll);
            self.commands.push(DisplayCommand::PopClip);
        }
        for &(rect, radius, scroll) in &open[shared..] {
            self.push_clip(rect, radius);
            self.open_scroll_of(scroll);
        }
    }

    /// The commands of a box's outline: none if it paints no outline.
    fn outline_commands(&self, layout_box: &LayoutBox) -> Vec<DisplayCommand> {
        use rustkit_css::OutlineStyle as Style;
        let s = &layout_box.style;
        if s.outline.style == Style::None
            || s.visibility != rustkit_css::Visibility::Visible
            || matches!(
                layout_box.box_type,
                BoxType::Text(_) | BoxType::AnonymousBlock | BoxType::LineBreak
            )
        {
            return Vec::new();
        }
        let font_size = match s.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let color = s.outline.color.unwrap_or(s.color);
        let offset = s.outline.used_offset(font_size, self.root_font_size);
        // `auto` is 2px whatever its width, its outer pixel outside the box,
        // rounded by 3px at least.
        let (width, reach) = if s.outline.style == Style::Auto {
            (2.0, offset + 1.0)
        } else {
            let width = s.outline.used_width(font_size, self.root_font_size);
            (width, offset + width)
        };
        if width <= 0.0 || color.a <= 0.0 {
            return Vec::new();
        }
        let border_box = outline_box(layout_box);
        // A negative offset shrinks the ring no smaller than twice its width
        // across, about the box's centre (CSS UI 4 §4.4; Chromium: an 80x50
        // box ringed 3px at -40px is a 6x6 block in its middle).
        let span = |start: f32, end: f32| {
            let (from, to) = (start - reach, end + reach);
            if to - from >= 2.0 * width {
                (from.round(), to.round())
            } else {
                let middle = (start + end) / 2.0;
                ((middle - width).round(), (middle + width).round())
            }
        };
        let (left, right) = span(border_box.x, border_box.right());
        let (top, bottom) = span(border_box.y, border_box.bottom());
        let outer = Rect::new(left, top, right - left, bottom - top);
        let radius = self.outline_radius(layout_box, reach);
        let (dark, light) = three_d_colors(color);
        let mut out = Vec::new();
        match s.outline.style {
            Style::None => {}
            Style::Solid => outline_ring(&mut out, outer, width, [color; 4], radius),
            Style::Auto => {
                let radius = BorderRadius {
                    top_left: at_least(radius.top_left, 3.0),
                    top_right: at_least(radius.top_right, 3.0),
                    bottom_right: at_least(radius.bottom_right, 3.0),
                    bottom_left: at_least(radius.bottom_left, 3.0),
                };
                outline_ring(&mut out, outer, width, [color; 4], radius);
            }
            Style::Dashed | Style::Dotted if radius.is_zero() => {
                let style = if s.outline.style == Style::Dashed {
                    rustkit_css::BorderStyle::Dashed
                } else {
                    rustkit_css::BorderStyle::Dotted
                };
                outline_dashes(&mut out, outer, width, color, style, self.visible_through_clips());
            }
            // The ring command has no dash pattern: a rounded one is drawn solid.
            Style::Dashed | Style::Dotted => {
                outline_ring(&mut out, outer, width, [color; 4], radius)
            }
            Style::Double if width < 3.0 => {
                outline_ring(&mut out, outer, width, [color; 4], radius)
            }
            Style::Double => {
                let stroke = (width / 3.0).round();
                outline_ring(&mut out, outer, stroke, [color; 4], radius);
                let inner = width - stroke;
                outline_ring(&mut out, inset(outer, inner), stroke, [color; 4], shrunk(radius, inner));
            }
            Style::Groove | Style::Ridge if width < 2.0 => {
                outline_ring(&mut out, outer, width, [color; 4], radius)
            }
            Style::Groove | Style::Ridge => {
                let (near, far) = if s.outline.style == Style::Groove { (dark, light) } else { (light, dark) };
                let outer_part = (width / 2.0).ceil();
                outline_ring(&mut out, outer, outer_part, [near, far, far, near], radius);
                outline_ring(
                    &mut out,
                    inset(outer, outer_part),
                    width - outer_part,
                    [far, near, near, far],
                    shrunk(radius, outer_part),
                );
            }
            Style::Inset => outline_ring(&mut out, outer, width, [dark, light, light, dark], radius),
            Style::Outset => outline_ring(&mut out, outer, width, [light, dark, dark, light], radius),
        }
        out
    }

    /// What the clips open around the box being painted let through, in its
    /// coordinates, or `None` when that is not known here: under a transform
    /// (the clips are outside it), or with no clip listed. Each listed clip
    /// sits outside its own scroll and the scrolls of the clips inside it.
    fn visible_through_clips(&self) -> Option<Rect> {
        if self.transformed_ancestors > 0 || self.escapable_clips.is_empty() {
            return None;
        }
        let (mut dx, mut dy) = (0.0, 0.0);
        let mut visible: Option<Rect> = None;
        for &(rect, _, (sx, sy)) in self.escapable_clips.iter().rev() {
            dx += sx;
            dy += sy;
            let clip = Rect::new(rect.x + dx, rect.y + dy, rect.width, rect.height);
            visible = Some(match visible {
                None => clip,
                Some(v) => {
                    let (x, y) = (v.x.max(clip.x), v.y.max(clip.y));
                    let right = v.right().min(clip.right()).max(x);
                    let bottom = v.bottom().min(clip.bottom()).max(y);
                    Rect::new(x, y, right - x, bottom - y)
                }
            });
        }
        visible
    }

    /// The outer radii of the ring around a box that has a radius: each grows
    /// with the ring's reach, and a corner with none stays square.
    fn outline_radius(&self, layout_box: &LayoutBox, reach: f32) -> BorderRadius {
        let radius = self.border_radius_px(layout_box);
        let grown = |c: CornerRadius| CornerRadius {
            h: if c.h > 0.0 { (c.h + reach).max(0.0) } else { 0.0 },
            v: if c.v > 0.0 { (c.v + reach).max(0.0) } else { 0.0 },
        };
        BorderRadius {
            top_left: grown(radius.top_left),
            top_right: grown(radius.top_right),
            bottom_right: grown(radius.bottom_right),
            bottom_left: grown(radius.bottom_left),
        }
    }

    pub(crate) fn translate(x: f32, y: f32) -> DisplayCommand {
        DisplayCommand::PushTransform {
            matrix: [1.0, 0.0, 0.0, 1.0, x, y],
            origin: (0.0, 0.0),
        }
    }

    /// Open the translate of an element scroll, if it scrolled.
    fn open_scroll_of(&mut self, scroll: (f32, f32)) {
        if scroll != (0.0, 0.0) {
            self.commands.push(Self::translate(-scroll.0, -scroll.1));
            self.open_element_scroll.0 += scroll.0;
            self.open_element_scroll.1 += scroll.1;
        }
    }

    /// Close what `open_scroll_of` opened.
    fn close_element_scroll(&mut self, scroll: (f32, f32)) {
        if scroll != (0.0, 0.0) {
            self.commands.push(DisplayCommand::PopTransform);
            self.open_element_scroll.0 -= scroll.0;
            self.open_element_scroll.1 -= scroll.1;
        }
    }

    /// The `opacity` this box fades its subtree by. A text run is not an
    /// element: its style is its parent's, copied (a pseudo-element's text
    /// child clones the whole pseudo style), so the value on it is the
    /// parent's own and applying it would fade the text twice.
    fn group_opacity(layout_box: &LayoutBox) -> f32 {
        if matches!(layout_box.box_type, BoxType::Text(_)) {
            return 1.0;
        }
        // Keyframe animations are parsed and not run, so a box that names one
        // paints the frame it settles on. The fade-in idiom (`opacity: 0;
        // animation: appear 1s forwards`) would otherwise be invisible for
        // good, and an animation that could not be settled is not faded, as
        // no box was before opacity was painted. Remove when the engine runs
        // animations.
        let animation = layout_box.style.animation_name.trim();
        if !animation.is_empty() && !animation.eq_ignore_ascii_case("none") {
            return layout_box.style.animation_settled_opacity.unwrap_or(1.0);
        }
        let opacity = layout_box.style.opacity;
        if opacity.is_nan() {
            1.0
        } else {
            opacity.clamp(0.0, 1.0)
        }
    }

    /// css-overflow-3 §5.1: `text-overflow` applies to block containers
    /// whose `overflow` is other than `visible`, and governs THEIR line
    /// boxes only. Entering a block container therefore replaces the
    /// current scope — with an ellipsis scope at the block's content edge,
    /// or with none — and returns the outer scope for the caller to
    /// restore. Inline-level and anonymous boxes return `None`: they paint
    /// inside the nearest block container's scope.
    fn enter_ellipsis_scope(&mut self, layout_box: &LayoutBox) -> Option<Option<EllipsisScope>> {
        if !matches!(layout_box.box_type, BoxType::Block) {
            return None;
        }
        let s = &layout_box.style;
        let clips = s.overflow_x != rustkit_css::Overflow::Visible
            || s.overflow_y != rustkit_css::Overflow::Visible;
        let scope = if clips && s.text_overflow == rustkit_css::TextOverflow::Ellipsis {
            let c = &layout_box.dimensions.content;
            Some(EllipsisScope {
                limit_x: c.x + c.width,
                lines: Vec::new(),
            })
        } else {
            None
        };
        Some(std::mem::replace(&mut self.ellipsis, scope))
    }

    /// Text has no outline, backdrop, shape clip or group opacity of its
    /// own. Pseudo-element text can still carry transforms and filters.
    pub(crate) fn plain_text_leaf(b: &LayoutBox) -> bool {
        matches!(b.box_type, BoxType::Text(_))
            && b.children.is_empty()
            && b.position == Position::Static
            && b.float == Float::None
            && b.sticky_rule.get().is_none()
            && b.stacking_context.is_none()
            && b.style.filter.is_empty()
            && b.style.transform.ops.is_empty()
            && b.style.translate.is_none()
            && b.style.rotate.is_none()
            && b.style.scale.is_none()
            && b.style.overflow_x == rustkit_css::Overflow::Visible
            && b.style.overflow_y == rustkit_css::Overflow::Visible
    }

    /// Render a layout box's own content (shadows, background, borders, text, images).
    fn render_box_content(&mut self, layout_box: &LayoutBox) {
        // `visibility: hidden` hides the box's own painting only; its
        // children are still visited and may be `visible` again.
        if layout_box.style.visibility != rustkit_css::Visibility::Visible {
            return;
        }
        // A text run is not an element (CSS 2.1 §14.2: backgrounds, borders
        // and shadows belong to elements), so it paints glyphs only. Its
        // style can still carry box decorations: the engine copies
        // `background_gradient` onto every text child for gradient text,
        // and a pseudo-element's text child clones the whole pseudo style.
        // Painting them repainted the parent's gradient, rescaled to the
        // run's own rect (image-gallery: a gradient tile behind every emoji).
        if matches!(layout_box.box_type, BoxType::Text(_)) {
            self.render_text(layout_box);
            return;
        }
        // Box shadows (outer) are drawn first, behind the element
        self.render_box_shadows(layout_box);
        // Then background
        self.render_background(layout_box);
        // Then inset shadows (on top of background, inside the box)
        self.render_inset_shadows(layout_box);
        // Then borders
        self.render_borders(layout_box);
        // Then text
        self.render_text(layout_box);
        // Then images (replaced content)
        self.render_replaced_content(layout_box);
    }

    /// Render a layout box and its children (legacy method).
    #[allow(dead_code)]
    fn render_box(&mut self, layout_box: &LayoutBox) {
        // Box shadows (outer) are drawn first, behind the element
        self.render_box_shadows(layout_box);
        // Then background
        self.render_background(layout_box);
        // Then inset shadows (on top of background, inside the box)
        self.render_inset_shadows(layout_box);
        // Then borders
        self.render_borders(layout_box);
        // Then text
        self.render_text(layout_box);
        // Then images (replaced content)
        self.render_replaced_content(layout_box);

        for child in &layout_box.children {
            self.render_box(child);
        }
    }

    /// The `BackdropFilter` command of a box with a `backdrop-filter`
    /// that paints something. A hidden box and a text run paint none.
    fn backdrop_filter(&mut self, layout_box: &LayoutBox, own_groups: u8) {
        let s = &layout_box.style;
        if s.backdrop_filter.is_empty()
            || s.visibility != rustkit_css::Visibility::Visible
            || matches!(layout_box.box_type, BoxType::Text(_))
        {
            return;
        }
        let font_px = match s.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let Some(steps) = filter_steps(&s.backdrop_filter, font_px, self.root_font_size) else {
            return;
        };
        let rect = layout_box.dimensions.border_box();
        if steps.is_empty() || rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        self.commands.push(DisplayCommand::BackdropFilter {
            rect,
            border_radius: self.border_radius_px(layout_box),
            steps,
            own_groups,
        });
    }

    /// Render box shadows (must be called before background).
    fn render_box_shadows(&mut self, layout_box: &LayoutBox) {
        if layout_box.style.box_shadows.is_empty() {
            return;
        }
        let box_rect = layout_box.dimensions.border_box();
        let border_radius = self.border_radius_px(layout_box);

        // The first shadow is top-most (css-backgrounds-3 §7.1): painted
        // last.
        for shadow in layout_box.style.box_shadows.iter().rev() {
            if shadow.is_visible() && !shadow.inset {
                self.commands.push(DisplayCommand::BoxShadow {
                    offset_x: shadow.offset_x,
                    offset_y: shadow.offset_y,
                    blur_radius: shadow.blur_radius,
                    spread_radius: shadow.spread_radius,
                    color: shadow.color,
                    rect: box_rect,
                    border_radius,
                    inset: false,
                });
            }
        }
    }

    /// Render inset box shadows (called after background).
    fn render_inset_shadows(&mut self, layout_box: &LayoutBox) {
        if layout_box.style.box_shadows.is_empty() {
            return;
        }
        // An inset shadow is drawn inside the padding box, whose corners are
        // the border box's inset by the border widths (CSS Backgrounds 3
        // §7.1, §5.2).
        let d = &layout_box.dimensions;
        let box_rect = d.padding_box();
        let outer = self.border_radius_px(layout_box);
        let b = &d.border;
        let border_radius = BorderRadius {
            top_left: outer.top_left.inset(b.left, b.top),
            top_right: outer.top_right.inset(b.right, b.top),
            bottom_right: outer.bottom_right.inset(b.right, b.bottom),
            bottom_left: outer.bottom_left.inset(b.left, b.bottom),
        };

        for shadow in layout_box.style.box_shadows.iter().rev() {
            if shadow.is_visible() && shadow.inset {
                self.commands.push(DisplayCommand::BoxShadow {
                    offset_x: shadow.offset_x,
                    offset_y: shadow.offset_y,
                    blur_radius: shadow.blur_radius,
                    spread_radius: shadow.spread_radius,
                    color: shadow.color,
                    rect: box_rect,
                    border_radius,
                    inset: true,
                });
            }
        }
    }
}

/// PAINT-0 seating probe gate (forensics 2026-07-16-paint0-glyph-seat).
/// RUSTKIT_PAINT_PROBE=1 logs the layout half of the glyph seating chain
/// (line_height -> half_leading -> y_cmd) so flat-1.2 and metrics-normal
/// builds can be diffed line-by-line. Zero cost when off.
fn paint0_probe() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("RUSTKIT_PAINT_PROBE").as_deref() == Ok("1"))
}
