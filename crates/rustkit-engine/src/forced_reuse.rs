//! FORCED-LAYOUT-REUSE: the end-of-task relayout paints the tree the task's
//! last forced layout built, when nothing that build read has changed since.
//!
//! A script that writes and then reads geometry (`el.offsetHeight`) forces a
//! build and layout of the whole document there and then. When the task
//! ends, the relayout it dirtied built and laid out the same document again:
//! on the census2x elements page (31,614 elements) each mutate phase paid
//! for two full builds, ~800 ms of them the second, which found nothing new
//! (`RUSTKIT_INCREMENTAL_LAYOUT=verify`: `unchanged`).
//!
//! The forced layout keeps its tree here with a [`Stamp`] of everything the
//! build read. The relayout takes it, and paints it instead of building
//! when the stamp it takes now is the same, the relayout was asked for by
//! script alone, and nothing animates. Any other relayout drops it.
//!
//! What a stamp covers, and so what refuses the tree:
//! - the DOM: [`rustkit_dom::mutation_generation`] moves at every write to
//!   any tree on the thread (a frame's document too), the `<style>` text a
//!   CSSOM edit writes, `adoptedStyleSheets`, a sheet's `disabled`, and
//!   `CSS.registerProperty`;
//! - the view: its size (and so every media query: RustKit's media features
//!   other than the viewport's are constants), the device pixel ratio, the
//!   URL, the focused node, and the `<link>` sheets the build was handed;
//! - web fonts ([`rustkit_layout::webfonts::generation`]) and images (the
//!   image cache's and the SVG image cache's generation);
//! - the hovered, pressed and focus chains and `:focus-visible`;
//! - control state (`:checked`, values, selections);
//! - element scroll offsets and the script animation layer;
//! - the container sizes `@container` queries are answered with, and the
//!   video sizes media boxes are laid out at;
//! - the document and the `<link>` sheets by identity (an empty sheet list
//!   is any empty list).
//!
//! Document state outside the tree that the cascade reads moves the DOM
//! write count too (`rustkit_dom::mutation_generation`): `:defined` (a
//! custom element define, the load's settle), a sheet's `disabled`, and
//! `CSS.registerProperty`.
//!
//! The tree lives from the forced read to the end of its task: the task's
//! flush drops what its relayout did not take (`Engine::flush_script_dom_writes`).
//!
//! A build that stopped before it settled keeps no reusable tree: the
//! container query passes or the styled scrollbar passes at their cap with
//! sizes or bars still moving ("miss:containers_unsettled",
//! "miss:scrollbars_unsettled"). What it stored is newer than what it laid
//! out with, so a build after it would go on from there.
//!
//! Read by a build and not stamped, each safe for its own reason:
//! - failed images (`ViewLayout::failed_images`): written only by image
//!   load events, which run between tasks, never between a task's forced
//!   read and its relayout (and the tree does not outlive its task);
//! - the root font size (`ViewLayout::root_font_px`): carried forward from
//!   the last build as a start only. Every build sets it from `<html>`'s
//!   style before anything below it resolves `rem`, and that style's inputs
//!   are stamped;
//! - the styled scrollbar marks and the root's bar
//!   (`ViewLayout::scrollbar_marks`, `root_scrollbar`): carried forward from
//!   the last layout as its start. A layout that settled stored the marks it
//!   laid out with, so a build from them lays out the same; one that did not
//!   settle refuses its tree (above).
//!
//! The animation clock is not in it: it moves between a read and the frame
//! in a live turn, and a build reads it only for what animates, which
//! refuses the tree anyway (below).
//!
//! A relayout refuses the tree for itself (`Engine::relayout`) when a cause
//! other than a script's writes asked for it (a resize, a sheet, font or
//! image arriving, a hover, an animation frame), when a pointer restyle is
//! pending, or when the task scrolled (sticky boxes are placed from the
//! scroll offsets). The animation state refuses it too: a running or
//! starting transition, any CSS animation on record (one waiting out its
//! delay starts on the clock alone), an svg paint transition, a pending
//! animation control, or any captured animation baseline (the forced build
//! leaves the baseline as the view painted it, and only a build that paints
//! sets it).
//!
//! `RUSTKIT_FORCED_REUSE`: `on` (default), `off`, `verify`. Verify, and
//! `RUSTKIT_INCREMENTAL_LAYOUT=verify`, build in full anyway, compare the
//! tree that would have been reused with it box for box (styles and
//! geometry), log and count every difference, and paint the full build.
//! Reuse is off while `RUSTKIT_INCREMENTAL_LAYOUT=on` (that path keeps its
//! own tree) and while `RUSTKIT_RETAINED_STYLES` is not `off` (its builds
//! keep and splice trees of their own).

use crate::layout_ctx::{BuildView, LayoutCtx, ViewLayout};
use rustkit_dom::Document;
use rustkit_layout::LayoutBox;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Off,
    On,
    Verify,
}

pub(crate) fn mode_from(value: Option<&str>) -> Mode {
    match value {
        Some("off") | Some("0") => Mode::Off,
        Some("verify") => Mode::Verify,
        _ => Mode::On,
    }
}

thread_local! {
    static TEST_MODE: Cell<Option<Mode>> = const { Cell::new(None) };
    /// Why the last relayout did or did not take the forced tree, for its log line.
    static LAST: RefCell<&'static str> = const { RefCell::new("-") };
    /// Verify: differences found on this thread (tests read it).
    static DIFFERENCES: Cell<u32> = const { Cell::new(0) };
    /// Tests: every outcome noted, in order (`note`; the log line reads only the last).
    #[cfg(test)]
    static OUTCOMES: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

/// `RUSTKIT_FORCED_REUSE`, read once; a test's own mode first.
pub(crate) fn mode() -> Mode {
    if let Some(mode) = TEST_MODE.with(Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| mode_from(std::env::var("RUSTKIT_FORCED_REUSE").ok().as_deref()))
}

/// Run this thread's relayouts under `mode`; `None` goes back to the environment's.
#[cfg(test)]
pub(crate) fn set_mode_for_test(mode: Option<Mode>) {
    TEST_MODE.with(|m| m.set(mode));
}

/// Whether forced layouts keep their tree at all: reuse on or checked, and
/// no other path that keeps trees of its own.
pub(crate) fn keeps_trees() -> bool {
    mode() != Mode::Off
        && crate::incremental_layout::mode() != crate::incremental_layout::Mode::On
        && crate::retained_styles_off()
}

/// Whether a relayout that may reuse builds in full beside it and compares.
pub(crate) fn verifies() -> bool {
    mode() == Mode::Verify || crate::incremental_layout::mode() == crate::incremental_layout::Mode::Verify
}

pub(crate) fn note(outcome: &'static str) {
    LAST.with(|l| *l.borrow_mut() = outcome);
    #[cfg(test)]
    OUTCOMES.with(|o| o.borrow_mut().push(outcome));
}

/// The last relayout's outcome, taken (`-` when none was noted).
pub(crate) fn take_last() -> &'static str {
    LAST.with(|l| std::mem::replace(&mut *l.borrow_mut(), "-"))
}

/// Tests: the outcomes since the last call.
#[cfg(test)]
pub(crate) fn take_outcomes() -> Vec<&'static str> {
    OUTCOMES.with(|o| std::mem::take(&mut *o.borrow_mut()))
}

pub(crate) fn note_difference() {
    DIFFERENCES.with(|d| d.set(d.get() + 1));
}

#[cfg(test)]
pub(crate) fn differences() -> u32 {
    DIFFERENCES.with(Cell::get)
}

/// What a build of a view reads besides the DOM's own contents, and the
/// DOM's write count. Two equal stamps: a build at the second builds what a
/// build at the first built.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Stamp {
    document: Same<Document>,
    dom: u64,
    bounds: (u32, u32),
    url: Option<url::Url>,
    viewport: Option<(u32, u32)>,
    dpr: u32,
    focus: Option<usize>,
    sheets: SameList<rustkit_css::Stylesheet>,
    sheet_owners: SameList<rustkit_dom::NodeId>,
    fonts: u64,
    images: u64,
    hover: Vec<usize>,
    active: Vec<usize>,
    focused: Option<usize>,
    focus_chain: Vec<usize>,
    focus_visible: bool,
    controls: u64,
    element_scrolls: u64,
    animated: u64,
    containers: u64,
    /// Why the build did not settle, if it did not: the container query passes or the styled
    /// scrollbar passes stopped at their cap still moving. What it stored is newer than what it
    /// laid out with, so a build now would not build this tree (`LayoutCtx::lay_out_document`,
    /// `ViewLayout::container_unsettled`, `ViewLayout::scrollbars_unsettled`).
    unsettled: Option<&'static str>,
    media_sizes: Vec<(usize, u32, u32, String)>,
    animations_disabled: bool,
}

impl Stamp {
    pub(crate) fn take(
        lctx: &LayoutCtx,
        lay: &ViewLayout,
        document: &Rc<Document>,
        building: &BuildView,
        bounds: (u32, u32),
    ) -> Stamp {
        let anims = lay.animations.borrow();
        Stamp {
            document: Same(document.clone()),
            dom: rustkit_dom::mutation_generation(),
            bounds,
            url: building.url.clone(),
            viewport: building.viewport.map(|(w, h)| (w.to_bits(), h.to_bits())),
            dpr: building.dpr.to_bits(),
            focus: building.focus.map(|n| n.raw()),
            sheets: SameList(building.external_sheets.clone()),
            sheet_owners: SameList(building.external_sheet_owners.clone()),
            fonts: rustkit_layout::webfonts::generation(),
            images: lctx.image_generation(),
            hover: lay.hover_chain.borrow().clone(),
            active: lay.active_chain.borrow().clone(),
            focused: lay.focused_node.get().map(|n| n.raw()),
            focus_chain: lay.focus_chain.borrow().clone(),
            focus_visible: lay.focus_visible.get(),
            controls: controls_fingerprint(lay),
            element_scrolls: lay.element_scrolls.borrow().generation,
            animated: lay.animated.borrow().generation,
            containers: crate::containers_fingerprint(&lay.container_sizes.borrow()),
            unsettled: None,
            media_sizes: {
                let mut sizes: Vec<(usize, u32, u32, String)> =
                    lay.media_sizes.borrow().iter().map(|(n, (w, h, s))| (*n, *w, *h, s.clone())).collect();
                sizes.sort_unstable();
                sizes
            },
            animations_disabled: anims.disabled,
        }
    }

    /// This stamp, for a build that stopped unsettled for `why` (a `miss:` outcome).
    pub(crate) fn unsettled(mut self, why: Option<&'static str>) -> Stamp {
        self.unsettled = why;
        self
    }

    /// The document element's class differs. That accounts for exactly one write.
    pub(crate) fn single_write(mut self, now: &Stamp) -> bool {
        self.dom = self.dom.wrapping_add(1);
        let outcome = self.first_difference(now);
        tracing::debug!(outcome, writes = now.dom.wrapping_sub(self.dom).wrapping_add(1), "Root style inputs");
        outcome == "hit"
    }

    /// Reject a missing write even if the log appears complete. For an append
    /// the earlier records must belong to the new subtree alone.
    pub(crate) fn edits(mut self, now: &Stamp, log: &rustkit_bindings::MutationLog) -> Option<Edit> {
        use rustkit_bindings::MutationKind;
        if log.full || log.records.is_empty() || log.records.len() > 256 {
            return None;
        }
        let (edit, extra) = match log.records.as_slice() {
            [r] if r.kind == MutationKind::ChildList && r.child.is_some() && r.gap.is_some() => (Edit::Local, 0),
            records if records.iter().all(|r| r.kind == MutationKind::Text) => (Edit::Local, 0),
            [r] if r.kind == MutationKind::Style && r.attr.as_deref() == Some("style") => (Edit::Size(r.node), 0),
            records => append_edit(&self.document.0, records)?,
        };
        let writes = now.dom.wrapping_sub(self.dom);
        self.dom = self.dom.wrapping_add(log.records.len() as u64 + extra);
        let outcome = self.first_difference(now);
        tracing::debug!(writes, records = log.records.len(), extra, outcome, "Forced subtree inputs");
        (outcome == "hit").then_some(edit)
    }

    /// The first field that differs from `other`, for the log line.
    pub(crate) fn first_difference(&self, other: &Stamp) -> &'static str {
        if let Some(why) = self.unsettled {
            return why;
        }
        macro_rules! first {
            ($($field:ident => $name:literal),* $(,)?) => {
                $(if self.$field != other.$field { return $name; })*
            };
        }
        first!(
            document => "miss:document",
            dom => "miss:dom_written",
            bounds => "miss:resized",
            url => "miss:url",
            viewport => "miss:viewport",
            dpr => "miss:dpr",
            focus => "miss:focus",
            sheets => "miss:sheets",
            sheet_owners => "miss:sheets",
            fonts => "miss:fonts",
            images => "miss:images",
            hover => "miss:hover",
            active => "miss:active",
            focused => "miss:focus",
            focus_chain => "miss:focus",
            focus_visible => "miss:focus",
            controls => "miss:controls",
            element_scrolls => "miss:element_scroll",
            animated => "miss:script_animation",
            containers => "miss:containers",
            media_sizes => "miss:media_sizes",
            animations_disabled => "miss:animations_disabled",
        );
        "hit"
    }
}

/// One object by identity: the same `Rc`, held so the address cannot be reused by another.
pub(crate) struct Same<T>(Rc<T>);

impl<T> Clone for Same<T> {
    fn clone(&self) -> Self {
        Same(self.0.clone())
    }
}

impl<T> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> std::fmt::Debug for Same<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Same({:p})", Rc::as_ptr(&self.0))
    }
}

/// A shared list by identity, held as `Same` is; every empty list is the same (a view with no
/// `<link>` sheets makes a new empty one for each build).
pub(crate) struct SameList<T>(Rc<Vec<T>>);

impl<T> Clone for SameList<T> {
    fn clone(&self) -> Self {
        SameList(self.0.clone())
    }
}

impl<T> PartialEq for SameList<T> {
    fn eq(&self, other: &Self) -> bool {
        (self.0.is_empty() && other.0.is_empty()) || Rc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> std::fmt::Debug for SameList<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SameList({} at {:p})", self.0.len(), Rc::as_ptr(&self.0))
    }
}

/// Control state a build reads: `:checked`, values (`:placeholder-shown`,
/// the text drawn) and selections.
fn controls_fingerprint(lay: &ViewLayout) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut checked: Vec<(usize, bool)> = lay.checked_states.borrow().iter().map(|(k, v)| (*k, *v)).collect();
    checked.sort_unstable();
    checked.hash(&mut h);
    let mut values: Vec<(usize, String, usize, usize)> = lay
        .edit_states
        .borrow()
        .iter()
        .map(|(k, v)| {
            let selection = v.selection();
            (*k, v.value(), selection.start, selection.end)
        })
        .collect();
    values.sort_unstable();
    values.hash(&mut h);
    h.finish()
}

/// Why the view's animation state refuses a forced tree, if it does.
pub(crate) fn animations_refuse(lay: &ViewLayout) -> Option<&'static str> {
    let anims = lay.animations.borrow();
    if anims.running() || anims.svg_moving() {
        return Some("miss:animations_running");
    }
    if anims.has_css_animations() {
        return Some("miss:css_animations");
    }
    if !anims.svg_lane_empty() {
        return Some("miss:svg_transitions");
    }
    if !anims.captured.is_empty() {
        return Some("miss:animation_baseline");
    }
    drop(anims);
    let animated = lay.animated.borrow();
    if !animated.controls.is_empty() || !animated.script.is_empty() {
        return Some("miss:script_animation");
    }
    None
}

/// A forced layout's tree, laid out, and what it was built from.
pub(crate) struct ForcedTree {
    pub(crate) tree: Rc<LayoutBox>,
    pub(crate) max_scroll_y: f32,
    /// A single edit of the published tree changed no drawing commands.
    pub(crate) unchanged_paint: bool,
    pub(crate) stamp: Stamp,
}

impl ForcedTree {
    /// Both paint and SVG style reads need the exact inputs of the forced layout.
    pub(crate) fn reuse_outcome(
        &self,
        lctx: &LayoutCtx,
        lay: &ViewLayout,
        document: &Rc<Document>,
        building: &BuildView,
        bounds: (u32, u32),
    ) -> &'static str {
        animations_refuse(lay).unwrap_or_else(|| {
            let now = Stamp::take(lctx, lay, document, building, bounds);
            self.stamp.first_difference(&now)
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Edit {
    Local,
    Size(usize),
    Append(usize),
}

/// Only one live child-list change, at the end of a nonempty block.
/// An explicit move from another parent would carry a removal record.
fn append_edit(document: &Document, records: &[rustkit_bindings::MutationRecord]) -> Option<(Edit, u64)> {
    use rustkit_bindings::MutationKind;
    use rustkit_dom::{NodeId, NodeType};

    let (last, earlier) = records.split_last()?;
    if last.kind != MutationKind::ChildList || last.gap.is_some() {
        return None;
    }
    let child = last.child?;
    let root = document.get_node(NodeId::new(child))?;
    let parent = root.parent()?;
    let html = |node: &rustkit_dom::Node| matches!(&node.node_type, NodeType::Element { namespace, .. }
        if namespace.is_empty() || namespace == "http://www.w3.org/1999/xhtml");
    if !html(&root) || !html(&parent) || parent.id.raw() != last.node || !matches!(parent.tag_name(), Some("div" | "section" | "main" | "article"))
        || root.next_sibling().is_some() || !root.previous_sibling()?.is_element()
        || !matches!(root.tag_name(), Some("div" | "span" | "section" | "p" | "article"))
    {
        return None;
    }
    // The first sibling of a formerly unique type gains an :nth-of-type
    // segment in its reported selector. Leave that case to a full build.
    if parent.children().iter().filter(|c| c.tag_name() == root.tag_name()).count() == 2 {
        return None;
    }
    let mut fragment = false;
    for record in earlier {
        if record.gap.is_some() || !matches!(record.kind, MutationKind::Attribute | MutationKind::Style
            | MutationKind::Text | MutationKind::ChildList)
        {
            return None;
        }
        let mut node = document.get_node(NodeId::new(record.node))?;
        if !fragment && record.child == Some(child) && matches!(node.node_type, NodeType::DocumentFragment) {
            // Inserting a fragment drains it. The log records insertion
            // into the destination, but the unlink also advances the DOM.
            fragment = true;
            continue;
        }
        while node.id.raw() != child {
            node = node.parent()?;
        }
    }
    Some((Edit::Append(child), u64::from(fragment)))
}

/// Invalidation can reach nodes that no script directly wrote. Only the
/// parent's child list and the new branch may be dirty for a tail append.
pub(crate) fn append_is_local(
    document: &Document,
    child: usize,
    set: &crate::restyle_invalidation::DirtySet,
) -> bool {
    use crate::restyle_invalidation::{BOX, LAYOUT};
    use rustkit_dom::NodeId;
    let Some(parent) = document.get_node(NodeId::new(child)).and_then(|node| node.parent()) else {
        return false;
    };
    set.nodes.iter().all(|(&id, &bits)| {
        if id == parent.id.raw() {
            return bits == (BOX | LAYOUT);
        }
        let mut at = document.get_node(NodeId::new(id));
        while let Some(node) = at {
            if node.id.raw() == child {
                return true;
            }
            at = node.parent();
        }
        false
    })
}

/// A full build numbers an element before its parent decides whether to keep
/// its box. Preserve those gaps across edits, including empty blocks and
/// display:contents wrappers. Indexed by DOM node, not by layout box.
pub(crate) type Spans = rustkit_layout::hashers::FxHashMap<usize, usize>;

/// The numbered spans belong to a specific pair of unlaid and laid trees.
/// Keeping the weak reference lets a later size edit use only that exact layout.
pub(crate) struct SpliceBase {
    pub(crate) stamp: Stamp,
    pub(crate) spans: Spans,
    pub(crate) layout: std::rc::Weak<LayoutBox>,
}

/// Loan the published tree for the duration of a synchronous script call.
/// Readers use weak references until a successful flush replaces all sources.
/// Leave the old layout empty if it was consumed. The mandatory end-of-turn
/// publication then uses the forced tree, or rebuilds after further writes.
pub(crate) struct LayoutLoan<'a> {
    slot: &'a mut Option<Rc<LayoutBox>>,
    lay: &'a ViewLayout,
}

impl<'a> LayoutLoan<'a> {
    pub(crate) fn new(slot: &'a mut Option<Rc<LayoutBox>>, lay: &'a ViewLayout) -> Self {
        debug_assert!(lay.layout_loan.borrow().is_none());
        *lay.layout_loan.borrow_mut() = slot.take();
        Self { slot, lay }
    }
}

impl Drop for LayoutLoan<'_> {
    fn drop(&mut self) {
        *self.slot = self.lay.layout_loan.borrow_mut().take();
    }
}

/// Called only after the numbered subtree splice succeeded. Keep the newly
/// built tree unlaid for the next read and patch the previous layout instead.
/// A shared layout (e.g. an earlier read in this turn) costs one clone, as
/// keeping the unlaid tree for a normal layout would have done.
pub(crate) fn local_resize(lay: &ViewLayout, fresh: &LayoutBox) -> Option<LayoutBox> {
    let mut numbers = lay.forced_numbering.borrow_mut();
    let numbers = numbers.as_mut()?;
    let node = numbers.resize?;
    let previous = numbers.base.upgrade()?;
    let _time = crate::time_stage(crate::Stage::Layout);
    let change = rustkit_layout::incremental::prepare_resize(&previous, fresh, node)
        .map_err(|why| tracing::debug!(node, why, "Block resize needs full layout")).ok()?;
    let bb = change.replacement().dimensions.border_box();
    let mut loan = lay.layout_loan.borrow_mut();
    if loan.as_ref().is_some_and(|root| Rc::ptr_eq(root, &previous)) && Rc::strong_count(&previous) == 2 {
        // Only the published tree qualifies. A second read within the
        // same task can be based on a tree that was never painted.
        let old = change.path().iter().fold(&*previous, |b, &index| &b.children[index]);
        let blank = |b: &LayoutBox| {
            b.children.is_empty()
                && b.style.overflow_x == rustkit_css::Overflow::Visible
                && b.style.overflow_y == rustkit_css::Overflow::Visible
                && b.stacking_context.is_none()
                && rustkit_layout::DisplayList::build(b).commands.is_empty()
        };
        numbers.unchanged_paint = blank(old) && blank(change.replacement());
        loan.take();
    }
    let mut laid = Rc::unwrap_or_clone(previous);
    change.apply(&mut laid);
    numbers.measured = Some((node, crate::finite_f32(bb.width), crate::finite_f32(bb.height)));
    lay.block_resizes.set(lay.block_resizes.get() + 1);
    lay.layout_passes.set(lay.layout_passes.get() + 1);
    lay.layout_builds.set(lay.layout_builds.get() + 1);
    crate::work_counters::count(|c| c.layout_passes += 1);
    Some(laid)
}

#[derive(Default)]
pub(crate) struct Numbering {
    pub(crate) base: std::rc::Weak<LayoutBox>,
    pub(crate) measured: Option<(usize, f32, f32)>,
    pub(crate) unchanged_paint: bool,
    pub(crate) previous: Spans,
    pub(crate) current: Spans,
    /// Only a terminal removal may shrink a numbered interval. A retained
    /// tree would also need its ancestors' spans adjusted for the next edit.
    pub(crate) terminal: bool,
    pub(crate) append: Option<usize>,
    /// A single inline size write. Check the computed change against the
    /// previous pre-layout box before admitting the replacement.
    pub(crate) resize: Option<usize>,
    pub(crate) shrink: Option<(usize, usize)>,
}

impl Numbering {
    pub(crate) fn replace(&mut self, node: usize, kept: &LayoutBox, fresh: &mut LayoutBox) -> Option<()> {
        if let Some(target) = self.resize {
            if target != node || kept.node_id != Some(node) || fresh.node_id != Some(node)
                || !matches!(kept.box_type, rustkit_layout::BoxType::Block)
                || !matches!(fresh.box_type, rustkit_layout::BoxType::Block)
            {
                return None;
            }
            let mut expected = (*kept.style).clone();
            expected.width = fresh.style.width.clone();
            expected.height = fresh.style.height.clone();
            if expected != *fresh.style {
                return None;
            }
        }
        let old = *self.previous.get(&node)?;
        let new = *self.current.get(&node)?;
        let start = kept.identity.as_ref()?.element_id;
        let from = fresh.identity.as_ref()?.element_id;
        if old != new {
            if !self.terminal || new > old || self.shrink.is_some() {
                return None;
            }
            self.shrink = Some((start + old, old - new));
        }
        Self::align(fresh, from, start, new)
    }

    /// The new subtree follows all numbered boxes, including any dropped
    /// children counted in the parent's span. No existing number moves.
    pub(crate) fn append_child(
        &mut self,
        document: &Document,
        tree: &mut LayoutBox,
        child: usize,
        mut fresh: LayoutBox,
        max_id: usize,
    ) -> Option<()> {
        use rustkit_layout::BoxType;
        let node = document.get_node(rustkit_dom::NodeId::new(child))?;
        let parent = node.parent()?;
        let raw = parent.id.raw();
        let kept = crate::box_of_node_mut(tree, raw)?;
        let children = parent.children();
        // Reusing the prefix is safe only if child assembly cannot change
        // its whitespace, anonymous boxes, pseudo-elements or list markers.
        if !matches!(kept.box_type, BoxType::Block) || kept.style.display != rustkit_css::Display::Block
            || kept.children.len() + 1 != children.len()
            || !kept.children.iter().zip(&children).all(|(b, n)| {
                b.node_id == Some(n.id.raw()) && matches!(b.box_type, BoxType::Block)
                    && b.style.display == rustkit_css::Display::Block
            })
            || fresh.style.display_modifier == rustkit_css::DisplayModifier::ListItem
            || !matches!(fresh.box_type, BoxType::Block | BoxType::Inline)
            || !matches!(fresh.style.display, rustkit_css::Display::Block | rustkit_css::Display::Inline | rustkit_css::Display::InlineBlock)
        {
            return None;
        }
        let start = kept.identity.as_ref()?.element_id + *self.previous.get(&raw)?;
        if start <= max_id {
            return None;
        }
        let len = *self.current.get(&child)?;
        let from = fresh.identity.as_ref()?.element_id;
        Self::align(&mut fresh, from, start, len)?;
        kept.children.push(fresh);
        let mut at = Some(parent);
        while let Some(n) = at {
            if let Some(size) = self.previous.get_mut(&n.id.raw()) {
                *size += len;
            }
            at = n.parent();
        }
        Some(())
    }

    fn align(b: &mut LayoutBox, from: usize, start: usize, len: usize) -> Option<()> {
        if let Some(identity) = b.identity() {
            let offset = identity.element_id.checked_sub(from)?;
            if offset >= len {
                return None;
            }
            b.renumber(start + offset);
        }
        for child in &mut b.children {
            Self::align(child, from, start, len)?;
        }
        Some(())
    }

    pub(crate) fn finish(&mut self, tree: &mut LayoutBox) {
        fn shift(b: &mut LayoutBox, end: usize, delta: usize) {
            if let Some(identity) = b.identity() {
                if identity.element_id >= end {
                    b.renumber(identity.element_id - delta);
                }
            }
            for child in &mut b.children {
                shift(child, end, delta);
            }
        }
        if let Some((end, delta)) = self.shrink {
            shift(tree, end, delta);
        }
        if !self.terminal {
            self.previous.extend(self.current.drain());
            self.current = std::mem::take(&mut self.previous);
        }
    }
}
