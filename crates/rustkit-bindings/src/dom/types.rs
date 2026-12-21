use crate::MutationLog;
use rustkit_dom::Node;
use std::collections::HashMap;
use std::rc::Rc;

/// Does this element match this selector list? `None` means the list is
/// invalid, and script throws `SyntaxError`.
pub type SelectorMatchFn = Rc<dyn Fn(&Rc<Node>, &str, &HashMap<usize, bool>) -> Option<bool>>;

/// Where the layout put one element, in document coordinates, as the engine
/// last measured it (`DomBindings::set_geometry`). The border box is what
/// `getBoundingClientRect()` and `offsetWidth` report; the client box is the
/// padding box (`clientWidth`); the scroll size is the extent of the content
/// and descendants inside the padding box (`scrollWidth`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Left and top border widths (`clientLeft`, `clientTop`).
    pub border_left: f32,
    pub border_top: f32,
    pub client_width: f32,
    pub client_height: f32,
    pub scroll_width: f32,
    pub scroll_height: f32,
    /// 0 static, 1 positioned (relative, absolute, sticky), 2 fixed.
    pub position: u8,
    /// The nearest element scroller or transformed box that moves this box
    /// (`x`, `y` are where layout put it, before any of them). Follow it up
    /// to add them up.
    pub scroller: Option<usize>,
    /// This box's own transform, about its origin, in layout coordinates, as
    /// `[a, b, c, d, e, f]`.
    pub transform: Option<[f32; 6]>,
    /// Whether this box is an element scroller itself.
    pub scrolls: bool,
    /// `position: sticky`: where it moves to. A sticky box is on the
    /// `scroller` chain of the boxes under it, since it moves them too.
    pub sticky: Option<rustkit_css::StickyRule>,
    /// In a fixed box the window's scroll does not move: its rect is where
    /// layout put it, wherever the page is.
    pub held: bool,
}

/// Element ids on a box's `scroller` chain that actually scroll (#850 /
/// ec0b831d). Transformed boxes ride the same chain so rects follow paint,
/// but `scrollChain` / `setOwn` must skip them.
pub(crate) fn scrolling_chain_ids(
    geometry: &HashMap<usize, BoxGeometry>,
    start: Option<usize>,
) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = start;
    while let Some(id) = at {
        match geometry.get(&id) {
            Some(g) => {
                if g.scrolls {
                    out.push(id);
                }
                at = g.scroller;
            }
            None => break,
        }
    }
    out
}

/// What moves a box from where layout put it (`DomHost::moved_by`).
#[derive(Clone, Copy, Default)]
pub(super) struct MovedBy {
    /// By the element scrollers above it.
    pub(super) scrolled: (f32, f32),
    /// By sticky boxes: its own shift and those above it.
    pub(super) stuck: (f32, f32),
    /// The part of `stuck` from inside the nearest scroller.
    pub(super) above: (f32, f32),
}

/// The offsets script scrolled a view's elements to, by raw NodeId: one table
/// the bindings and the engine share. Script writes it and reads it back at
/// once; the engine applies it when script settles (paint) and on a hit test.
/// It outlives the boxes: an element that goes `display: none` has its offset
/// back when it returns.
#[derive(Debug, Default)]
pub struct ElementScrolls {
    pub offsets: HashMap<usize, (f32, f32)>,
    /// Bumped by each write, so a layout tree knows it is behind.
    pub generation: u64,
    /// Whether a write has not been painted yet.
    pub unpainted: bool,
}

impl ElementScrolls {
    /// A new document: node ids restart.
    pub fn clear(&mut self) {
        self.offsets.clear();
        self.generation += 1;
        self.unpainted = false;
    }
}

/// What `DomBindings::share_element_scrolls` takes.
pub type SharedElementScrolls = Rc<std::cell::RefCell<ElementScrolls>>;

/// The animated-style layer page script drives through Web Animations,
/// shared between the bindings (script writes it) and the engine's build
/// (which overlays it on each element's cascaded style, above its CSS
/// animations and transitions, and leaves the `style` attribute alone),
/// plus the engine's own CSS animations as script sees them.
#[derive(Debug, Default)]
pub struct AnimatedStyles {
    /// Per raw NodeId, in animation order: `(property, value, composite)`
    /// with composite `replace`, `add` or `accumulate`. An entry composes
    /// on what the entries before it (and the CSS) left.
    pub script: HashMap<usize, Vec<(String, String, String)>>,
    /// Bumped by each write.
    pub generation: u64,
    /// The engine's CSS animations and transitions as of the last layout,
    /// what `getAnimations()` lists.
    pub css: Vec<CssAnimationInfo>,
    /// The properties those animate, per raw NodeId: a `getComputedStyle`
    /// read keeps the published row for them rather than the inline text.
    pub css_props: HashMap<usize, Vec<String>>,
    /// Script's `pause()`/`play()`/`cancel()`/`finish()` on those, for the
    /// engine to apply at its next layout.
    pub controls: Vec<CssAnimationControl>,
}

/// One of the engine's CSS animations or transitions, for script.
#[derive(Debug, Clone, PartialEq)]
pub struct CssAnimationInfo {
    /// The engine's id for this one animation or transition, unique in the
    /// view: script's `CSSAnimation`/`CSSTransition` object is keyed on it,
    /// so a restart or a same-name replacement is a new object.
    pub id: u64,
    /// The element: the originating element of a pseudo-element's.
    pub node: usize,
    /// `::before` or `::after` for a pseudo-element's animation
    /// (`effect.pseudoElement`), `None` for the element's own.
    pub pseudo: Option<&'static str>,
    /// `animation` or `transition`.
    pub kind: &'static str,
    /// The `animation` list index, or the transition's property index.
    pub index: usize,
    /// The `@keyframes` name, or the transitioned property.
    pub name: String,
    /// When it started (its delay counts from here), on the page's clock.
    pub start_ms: f64,
    /// The local time it is held at, when paused.
    pub paused_ms: Option<f64>,
    pub delay_ms: f64,
    pub duration_ms: f64,
    /// `f32::INFINITY` for `infinite`.
    pub iterations: f32,
    pub direction: &'static str,
    pub fill: &'static str,
    pub easing: String,
    /// Its active phase is over.
    pub ended: bool,
}

/// Script's control of one of the engine's CSS animations.
#[derive(Debug, Clone, PartialEq)]
pub struct CssAnimationControl {
    /// The animation's `CssAnimationInfo::id`.
    pub id: u64,
    pub node: usize,
    pub kind: String,
    /// `pause`, `play`, `cancel` or `finish`.
    pub op: String,
}

/// What `DomBindings::share_animated_styles` takes.
pub type SharedAnimatedStyles = Rc<std::cell::RefCell<AnimatedStyles>>;

/// Builds the geometry and computed-style maps of the layout it was made
/// for (`DomBindings::set_geometry_source`).
pub type GeometrySource =
    Box<dyn FnOnce() -> (HashMap<usize, BoxGeometry>, HashMap<usize, String>)>;

/// One element's computed style as `name\tvalue` lines, formatted on the
/// first read of that element (LAT8): a read of one element no longer
/// formats every element's. `None` when the layout has no style for it.
pub type ComputedLines = Rc<dyn Fn(usize) -> Option<String>>;

/// Whether an element's computed rows are svg content's paint rows alone (`fill`, `stroke`): the
/// engine has not styled it (SVG-CHILD-COMPUTED-STYLE).
pub(super) fn svg_paint_rows_only(lines: &str) -> bool {
    lines.lines().filter(|l| !l.is_empty()).all(|l| l.starts_with("fill\t") || l.starts_with("stroke\t"))
}

/// The node under a viewport point, from the layout's hit test. `scroll`
/// is the view's offset. `None` is a miss.
pub type HitTester = Rc<dyn Fn(f32, f32, (f32, f32)) -> Option<usize>>;

/// Where characters `[start, end)` of a text node (by NodeId, offsets in
/// characters) are in the layout: `[x, y, width, height]` per line, in
/// document coordinates (`Range.getClientRects`).
///
/// The second pair is the same span counted after white-space collapsing
/// (each run of white space as one character): the numbering of a run whose
/// white space collapses.
pub type TextRects = Rc<dyn Fn(usize, (usize, usize), (usize, usize)) -> Vec<[f32; 4]>>;

/// Control writes script made that the engine has not taken yet. A forced
/// layout copies them into the engine's edit state before it builds, and
/// drains what it applied (`ForcedLayout`).
#[derive(Default)]
pub struct ControlWrites {
    pub values: Vec<(usize, String)>,
    pub checked: Vec<(usize, Option<bool>)>,
    /// LAT19: the only write since the last published layout is Web
    /// Animations' layer: an animation frame over the published boxes
    /// answers the read without a build when it can. LAT22: whatever
    /// properties the layer holds, not only the paint ones (`transform`,
    /// `opacity`, colours); the frame itself refuses when a value a
    /// layout places moved (`LayoutCtx::animation_frame`), and the read
    /// then builds. Until 2026-11-12 one property outside the paint list
    /// (a constant `width` beside a `transform`) made every read of every
    /// frame build the whole tree.
    pub layer_only: bool,
    /// FORCED-SUBTREE-BUILD: the script writes since the last forced build in this task, or since
    /// the log was last taken (`None` when the bindings keep no log). `full` when the log overflowed
    /// or a mark with no record behind it is pending (`DirtyMark::unlogged`): no dirty set is
    /// trusted from it then.
    pub log_since: Option<MutationLog>,
    /// REBUILD-AUDIT-READS: the read needs computed style alone. The engine styles the DOM
    /// (the build) without the layout pass, and the result carries only `computed_lines`; its
    /// geometry, hit tester and text rects are not a layout's and are not used.
    pub style_only: bool,
    /// LAT22 probe: what the read was and what was pending, for the
    /// engine's log line when the read builds the tree.
    pub probe: ForcedReadProbe,
}

/// LAT22 probe (diagnostics only; shapes, never page content): the read
/// that asked for a forced layout and the writes pending at it.
#[derive(Default, Clone, Copy, Debug)]
pub struct ForcedReadProbe {
    /// The read's kind (`rect`, `offset`, `computed_style`, ...).
    pub read: &'static str,
    /// The kind of the first write since the last published layout.
    pub cause: &'static str,
    /// The element read, when the read is of one element.
    pub read_node: Option<usize>,
    /// A write other than Web Animations' layer is pending (a style,
    /// attribute, child-list, text or form write, logged or not).
    pub other_write_pending: bool,
    /// A write a layout can see is pending (false: only paint-layer
    /// writes, which is what `layer_only` says).
    pub layout_write_pending: bool,
}

/// Keep the size hint and the lazy measurement together. Replacing or
/// consuming the source always discards the old hint, too.
pub(crate) struct PendingGeometry {
    pub(crate) source: GeometrySource,
    pub(crate) offset_size: Option<(usize, f32, f32)>,
}

/// A layout of the DOM as it is now: what a forced layout publishes.
pub struct ForcedGeometry {
    /// Builds the geometry and computed-style maps of this layout, on the
    /// first read that needs them (as `DomBindings::set_geometry_source`).
    pub source: GeometrySource,
    /// Node and untransformed border-box size of a known single box.
    pub offset_size: Option<(usize, f32, f32)>,
    pub hit_tester: Option<HitTester>,
    /// The layout's text geometry, for `Range` rects.
    pub text_rects: Option<TextRects>,
    /// Formats one element's computed style of this layout on its first
    /// read (LAT8); `None` keeps whatever `source` returns.
    pub computed_lines: Option<ComputedLines>,
    /// The furthest the view can scroll over this layout, as
    /// `DomBindings::set_scroll_state` takes it.
    pub max_scroll: (f32, f32),
    /// LAT19: answered from an animation frame over the published boxes
    /// (`ControlWrites::layer_only`), not a build: not a forced layout.
    pub framed: bool,
}

/// REBUILD-AUDIT-READS: what a read of computed style alone reads: an element, and for
/// `innerText` its subtree too. `None`: unknown (counts as under a query container).
pub(crate) struct StyleScope {
    pub(crate) node: Option<Rc<Node>>,
    pub(crate) subtree: bool,
}

/// Which built styles `DomHost::container_reach` asks.
#[derive(Clone, Copy)]
pub(crate) enum StyleLines {
    /// The last style-only build's (`style_lines`).
    Styled,
    /// What was built before this read: the last layout's, and a style-only build since it.
    LastBuilt,
}

/// Lays the page out again for a read of geometry or computed style that
/// follows a script write in the same task (forced layout,
/// `DomBindings::set_forced_layout`). `None` when it cannot now: the read
/// answers from the last layout published.
pub type ForcedLayout = Rc<dyn Fn(&mut ControlWrites) -> Option<ForcedGeometry>>;

/// How many forced layouts one script task gets before its reads answer
/// from the last layout (Prometheus, #812 review): a write-read loop that
/// never settles cannot hold the page thread forever. cnn's header loop
/// needs 8. A count, not a time: a time limit made the page's answer depend
/// on the machine's load (at 1 s, cnn's loop ran out on a loaded seat and
/// laid the header out as before forced layout).
pub(crate) const FORCED_LAYOUTS_PER_TASK: u64 = 256;
