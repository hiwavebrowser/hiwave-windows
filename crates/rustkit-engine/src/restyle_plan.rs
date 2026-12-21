use super::*;

/// Incremental restyle mode: always `Reuse` in production; `Off` and `Verify`
/// remain available to unit tests via `StyleMemoScope::arm_with*`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum RestyleMode {
    Off,
    Reuse,
    Verify,
}

/// Box-tree reuse mode for images relayout: always `Reuse` in production;
/// `Off` and `Verify` remain available to unit tests via `StyleMemoScope::arm_with_tree`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum TreeReuse {
    Off,
    Reuse,
    Verify,
}

/// `RK_NO_POS` is set. Read once: the walk asks for every box.
pub(crate) fn positioning_disabled() -> bool {
    env_once!(bool, std::env::var("RK_NO_POS").is_ok())
}

/// `RK_NO_PSEUDO_POS` is set. Read once, like `positioning_disabled`.
pub(crate) fn pseudo_positioning_disabled() -> bool {
    env_once!(bool, std::env::var("RK_NO_PSEUDO_POS").is_ok())
}

/// A recording build's tree is not kept for the next one: a box in it takes its size from something a reused tree
/// cannot refresh (a `<video>`'s poster, which loads between two builds).
pub(crate) fn note_tree_unusable() {
    STYLE_MEMO.with(|m| {
        if let Some(memo) = m.borrow_mut().as_mut() {
            memo.tree_unusable = true;
        }
    });
}

/// A recording build with tree reuse on notes each `<img>` box's size
/// hints under its identity, for `refresh_image_sizes`.
pub(crate) fn note_snapshot_image(image_box: &LayoutBox, width: Option<f32>, height: Option<f32>) {
    STYLE_MEMO.with(|m| {
        if let Some(memo) = m.borrow_mut().as_mut() {
            if memo.tree_reuse == TreeReuse::Off || memo.in_build != Some(MemoUse::Record) {
                return;
            }
            match &image_box.identity {
                Some(identity) => {
                    memo.tree_images
                        .insert(identity.element_id, (width, height));
                }
                None => memo.tree_unusable = true,
            }
        }
    });
}

/// The animation key of a box: its element's raw NodeId, or the key of
/// the `::before`/`::after` it was generated for (CH2.E16).
pub(crate) fn animation_key_of(b: &LayoutBox) -> Option<usize> {
    b.node_id.or(b.pseudo_animation_key)
}

/// Extra space around the viewport for glyph overhang and pixel rounding.
pub(crate) const OUT_OF_VIEW_SLACK: f32 = 64.0;

/// Whether every box an animation frame changes (`by_node`) paints wholly
/// outside `viewport` (scroll x, scroll y, width, height), so the frame
/// changes nothing on screen. A box inside an ancestor that clips its
/// overflow is bounded by that ancestor's border box (railway's marquees).
/// Conservative: a changed element with no box, a box under a transform or a
/// fixed or sticky box (outside any clip), a positioned box under a clip, or
/// a box whose subtree has a shadow or a filter, counts as in view.
pub(crate) fn frame_out_of_view(
    root: &LayoutBox,
    by_node: &HashMap<usize, &layout_ctx::FrameChange>,
    viewport: (f32, f32, f32, f32),
) -> bool {
    use rustkit_layout::Position;
    let (vx, vy, vw, vh) = viewport;
    let view = rustkit_layout::Rect::new(
        vx - OUT_OF_VIEW_SLACK,
        vy - OUT_OF_VIEW_SLACK,
        vw + 2.0 * OUT_OF_VIEW_SLACK,
        vh + 2.0 * OUT_OF_VIEW_SLACK,
    );
    // The subtree's border boxes, or `None` when something in it can paint
    // past them or somewhere else.
    fn subtree_bounds(b: &LayoutBox) -> Option<(f32, f32, f32, f32)> {
        if matches!(b.position, Position::Fixed | Position::Sticky)
            || b.style.outline.style != rustkit_css::OutlineStyle::None
            || !b.style.box_shadows.is_empty()
            || !b.style.filter.is_empty()
            || !b.style.backdrop_filter.is_empty()
        {
            return None;
        }
        let r = b.dimensions.border_box();
        if ![r.x, r.y, r.width, r.height].iter().all(|v| v.is_finite()) {
            return None;
        }
        let mut out = (r.x, r.y, r.x + r.width, r.y + r.height);
        for child in &b.children {
            if !child.style.effective_transform().is_identity() {
                return None;
            }
            let c = subtree_bounds(child)?;
            out = (out.0.min(c.0), out.1.min(c.1), out.2.max(c.2), out.3.max(c.3));
        }
        Some(out)
    }
    // The bounds after the box's own translation.
    fn painted_bounds(b: &LayoutBox) -> Option<(f32, f32, f32, f32)> {
        let bounds = subtree_bounds(b)?;
        let transform = b.style.effective_transform();
        if transform.is_identity() {
            return Some(bounds);
        }
        let border = b.dimensions.border_box();
        let m = transform.to_matrix(border.width, border.height);
        // Translations preserve the overhang allowance. Scaling, skew or
        // rotation can magnify ink beyond it, so leave these to the painter.
        if m[..4] != [1.0, 0.0, 0.0, 1.0] || !m[4].is_finite() || !m[5].is_finite() {
            return None;
        }
        Some((bounds.0 + m[4], bounds.1 + m[5], bounds.2 + m[4], bounds.3 + m[5]))
    }
    // Every changed box. `unknown`: an ancestor moves it where its laid-out
    // place does not say (a transform, fixed or sticky). `clip`: the border
    // box of the nearest ancestor that clips its overflow, which bounds where
    // anything in it paints however it is scrolled or transformed (unless it
    // is positioned and may escape the clip).
    fn walk(
        b: &LayoutBox,
        by_node: &HashMap<usize, &layout_ctx::FrameChange>,
        unknown: bool,
        clip: Option<(f32, f32, f32, f32)>,
        view: &rustkit_layout::Rect,
        found: &mut std::collections::HashSet<usize>,
    ) -> bool {
        let in_view = |(x0, y0, x1, y1): (f32, f32, f32, f32)| {
            x1 > view.x && x0 < view.x + view.width && y1 > view.y && y0 < view.y + view.height
        };
        if let Some(key) = animation_key_of(b).filter(|key| by_node.contains_key(key)) {
            found.insert(key);
            let bounds = match clip {
                Some(clip) => Some(clip),
                None if unknown => None,
                None => painted_bounds(b),
            };
            match bounds {
                Some(bounds) if [bounds.0, bounds.1, bounds.2, bounds.3].iter().all(|v| v.is_finite()) && !in_view(bounds) => {}
                _ => return false,
            }
        }
        let transformed = !b.style.effective_transform().is_identity();
        let clips = b.style.overflow_x.clips_content() && b.style.overflow_y.clips_content();
        let (unknown, clip) = match clip {
            // Under a clip, only a box that may escape it (positioned) loses the bound.
            Some(_) => (unknown, clip),
            None => (unknown || transformed || !b.style.filter.is_empty()
                || matches!(b.position, Position::Fixed | Position::Sticky), clip),
        };
        // This box's own clip, when its border box is where it paints.
        let clip = match clip {
            None if clips && !unknown => {
                let r = b.dimensions.border_box();
                Some((r.x, r.y, r.x + r.width, r.y + r.height))
            }
            clip => clip,
        };
        b.children.iter().all(|child| {
            let escapes = clip.is_some() && matches!(child.position, Position::Absolute | Position::Fixed | Position::Sticky);
            let (unknown, clip) = if escapes { (true, None) } else { (unknown, clip) };
            walk(child, by_node, unknown, clip, view, found)
        })
    }
    let mut found = std::collections::HashSet::new();
    walk(root, by_node, false, None, &view, &mut found) && by_node.keys().all(|key| found.contains(key))
}

/// Whether a box is an element's own (not a text run, an anonymous box or
/// the box of another element).
pub(crate) fn element_box_of_other(b: &LayoutBox, node: usize) -> bool {
    b.node_id.is_some_and(|other| other != node)
}

/// Whether `b` or a box under it is fixed or sticky: a transform on an
/// ancestor holds them (layout reads whether it is the identity).
pub(crate) fn holds_fixed_or_sticky(b: &LayoutBox) -> bool {
    b.position == rustkit_layout::Position::Fixed
        || matches!(b.style.position, rustkit_css::Position::Fixed | rustkit_css::Position::Sticky)
        || b.children.iter().any(holds_fixed_or_sticky)
}

/// The runs under element box `b` that take its colour: text and
/// anonymous boxes, not other elements' boxes (or what is under them).
pub(crate) fn for_inherited_runs(b: &mut LayoutBox, node: usize, f: &mut dyn FnMut(&mut LayoutBox)) {
    for child in &mut b.children {
        if element_box_of_other(child, node) {
            continue;
        }
        f(child);
        for_inherited_runs(child, node, f);
    }
}

/// LAT2: whether the laid-out tree shows the last frame of every element
/// that `changes` moves, so that copying the new values onto it paints
/// what a relayout would: each of its boxes holds the old values, a
/// transform that becomes or stops being the identity holds no fixed or
/// sticky box, and a colour change reaches no other element that took
/// the old colour (it inherits it, and its own boxes are not patched).
/// LAT2: whether an animation frame of `changes` can be placed on the
/// laid-out boxes `layout` without a build (`Err` says why not).
pub(crate) fn check_frame_over(
    layout: &LayoutBox,
    document: &Document,
    changes: &[layout_ctx::FrameChange],
    by_node: &HashMap<usize, &layout_ctx::FrameChange>,
) -> Result<(), String> {
    // The canvas takes the root's and body's background at build.
    let root = document.document_element().map(|n| n.id.raw());
    let body = document.body().map(|n| n.id.raw());
    if changes.iter().any(|c| Some(c.node) == root || Some(c.node) == body) {
        return Err("the root element or body animates".into());
    }
    let mut found = std::collections::HashSet::new();
    check_animation_frame(layout, by_node, &mut found)?;
    // An element without a box (`display: contents`) passes its colour to
    // boxes this frame does not know.
    for change in changes {
        let colour = change.props.iter().any(|(i, _, _)| animations::prop_name(*i) == "color");
        if colour && !found.contains(&change.node) {
            return Err("an element without a box changes colour".into());
        }
    }
    Ok(())
}

/// `getComputedStyle(el, '::before')` reads the frame (CH2.E16): the
/// pseudo-elements' styles take its values.
pub(crate) fn apply_pseudo_frame(lay: &layout_ctx::ViewLayout, changes: &[layout_ctx::FrameChange]) {
    let mut pseudo_styles = lay.pseudo_styles.borrow_mut();
    for change in changes {
        let (node, Some(pseudo)) = animations::split_key(change.node) else {
            continue;
        };
        if let Some(style) = pseudo_styles.get_mut(&(node, pseudo)) {
            for (index, _, is) in &change.props {
                animations::set_prop_value(style, *index, is);
            }
            if let Some((_, settled)) = change.settled {
                style.animation_settled_opacity = settled;
            }
        }
    }
}

/// LAT19: what the view painted of its animated elements
/// (`Animations::captured`) and the clock it was built at. A forced
/// layout, which paints nothing, puts them back as it found them.
pub(crate) struct AnimationBaseline {
    pub(crate) captured: HashMap<usize, animations::Captured>,
    pub(crate) last_build_clock: Option<f64>,
}

impl AnimationBaseline {
    pub(crate) fn save(lay: &layout_ctx::ViewLayout) -> Self {
        let anims = lay.animations.borrow();
        AnimationBaseline { captured: anims.captured.clone(), last_build_clock: anims.last_build_clock }
    }

    pub(crate) fn restore(self, lay: &layout_ctx::ViewLayout) {
        let mut anims = lay.animations.borrow_mut();
        anims.captured = self.captured;
        anims.last_build_clock = self.last_build_clock;
    }
}

/// LAT19: a geometry read after a paint-only Web Animations layer write
/// (`ControlWrites::layer_only`): the frame at the animation clock placed
/// on a copy of the boxes the view painted (`layout`), as the paint-only
/// frame (`Engine::paint_animation_frame`) will place it when script
/// settles; no build. The animation baseline is left as it was, so that
/// frame still finds what moved and paints it. `Err` when the frame needs
/// a build (a layout property moved, a box does not show the last frame,
/// script's pause/play is pending, ...).
pub(crate) fn forced_animation_frame(
    lctx: &layout_ctx::LayoutCtx,
    lay: &Rc<layout_ctx::ViewLayout>,
    document: &Document,
    layout: &Rc<LayoutBox>,
    view: layout_ctx::BuildView,
    bounds: (u32, u32),
) -> Result<rustkit_bindings::ForcedGeometry, String> {
    if !lay.animated.borrow().controls.is_empty() {
        return Err("an animation control is pending".into());
    }
    let started = std::time::Instant::now();
    let baseline = AnimationBaseline::save(lay);
    let changes = lctx.animation_frame(view);
    baseline.restore(lay);
    let changes = changes?;
    let mut built = LayoutBox::clone(layout);
    if !changes.is_empty() {
        let by_node: HashMap<usize, &layout_ctx::FrameChange> = changes.iter().map(|c| (c.node, c)).collect();
        check_frame_over(&built, document, &changes, &by_node)?;
        apply_animation_frame(&mut built, &by_node);
        // A read writes the frame's pseudo-element values into the view's
        // shared `pseudo_styles` (as the paint-only frame does): the values
        // of this clock, which the frame painted when script settles writes
        // again; a full relayout instead rebuilds them all.
        apply_pseudo_frame(lay, &changes);
    }
    stamp_element_scrolls(&built, &lay.element_scrolls);
    built.stamp_sticky((bounds.0 as f32, bounds.1 as f32));
    let root_element = document.document_element().map(|e| e.id.raw());
    let content_height = scrollable_bottom(&built, lay.html_clips.get());
    let max_scroll = (0.0, (content_height - bounds.1 as f32).max(0.0));
    let built = Rc::new(built);
    debug!(elements = changes.len(), ms = started.elapsed().as_secs_f64() * 1000.0, "Forced read answered from an animation frame");
    let snapshot_of = built.clone();
    let styled = lay.clone();
    let styles_of = built.clone();
    Ok(rustkit_bindings::ForcedGeometry {
        offset_size: body_offset_size(&built),
        source: Box::new(move || {
            let _snapshot_time = time_stage(Stage::Snapshot);
            set_root_font_for(&snapshot_of, root_element, &styled);
            geometry_only(&snapshot_of, root_element)
        }),
        text_rects: Some(layout_text_rects({
            let built = built.clone();
            move || Some(built.clone())
        })),
        hit_tester: Some(layout_hit_tester(move || Some(built.clone()), lay.element_scrolls.clone())),
        computed_lines: Some(computed_lines_source(move || Some(styles_of.clone()), root_element, lay.clone())),
        max_scroll,
        framed: true,
    })
}

/// FORCED-READ: what one forced build cost. `took_ms` is the whole of it, from the decision to
/// build to the built tree. Inside it: `prepare_ms` (fonts and the SVG caches, before the build),
/// `build_ms` (the build stage: sheets, the rule index, the style of every element, the boxes) and
/// `layout_ms` (the layout stage), each summed over the build's passes (`passes`: more than one on
/// a page with container queries). `elements` is how many elements the last pass walked.
pub(crate) struct ForcedBuildCost {
    pub(crate) took_ms: f64,
    pub(crate) prepare_ms: f64,
    pub(crate) build_ms: f64,
    pub(crate) layout_ms: f64,
    pub(crate) elements: u32,
    pub(crate) passes: u32,
}

/// LAT22 probe: one info line for a read that builds the tree, and the
/// view's count of the reason. Shapes only: the reason, the read and write
/// kinds, the names of the properties Web Animations' layer holds (those of
/// the engine's animation property table; custom properties as `--custom`,
/// any other key as `other`), and whether the animated elements and the
/// element read are inside shadow trees. No text, no URLs, no values.
///
/// FORCED-READ: written after the build, with what it cost (`ForcedBuildCost`).
pub(crate) fn forced_read_probe(
    id: EngineViewId,
    lay: &layout_ctx::ViewLayout,
    document: &Document,
    probe: &rustkit_bindings::ForcedReadProbe,
    why: &str,
    cost: &ForcedBuildCost,
) {
    let in_shadow = |raw: usize| {
        document
            .get_node(rustkit_dom::NodeId::new(raw))
            .is_some_and(|node| node.containing_shadow_root().is_some())
    };
    let (props, animated, animated_in_shadow) = {
        let layer = lay.animated.borrow();
        let mut props: Vec<String> = layer
            .script
            .values()
            .flatten()
            // Keyframe keys are the page's: only names of the engine's own
            // animation property table are logged; any other is `other`.
            .map(|(prop, _, _)| match prop {
                p if p.starts_with("--") => "--custom".to_string(),
                p if !animations::prop_indices(p).is_empty() => p.to_ascii_lowercase(),
                _ => "other".to_string(),
            })
            .collect();
        props.sort();
        props.dedup();
        props.truncate(12);
        let animated = layer.script.len();
        let animated_in_shadow = layer.script.keys().filter(|raw| in_shadow(**raw)).count();
        (props.join(","), animated, animated_in_shadow)
    };
    let read_in_shadow = match probe.read_node {
        Some(raw) => match in_shadow(raw) {
            true => "yes",
            false => "no",
        },
        None => "unknown",
    };
    info!(
        ?id,
        why = %why,
        read = probe.read,
        cause = probe.cause,
        other_write_pending = probe.other_write_pending,
        layout_write_pending = probe.layout_write_pending,
        animated_props = %props,
        animated_elements = animated,
        animated_in_shadow,
        read_in_shadow,
        elements = cost.elements,
        passes = cost.passes,
        took_ms = %format!("{:.2}", cost.took_ms),
        prepare_ms = %format!("{:.2}", cost.prepare_ms),
        build_ms = %format!("{:.2}", cost.build_ms),
        layout_ms = %format!("{:.2}", cost.layout_ms),
        "Forced read builds the tree"
    );
    let mut counts = lay.forced_build_reasons.borrow_mut();
    // Bounded: reasons that name an element or a property are many.
    if counts.len() < 64 || counts.contains_key(why) {
        *counts.entry(why.to_string()).or_insert(0) += 1;
    }
}

pub(crate) fn check_animation_frame(
    b: &LayoutBox,
    changes: &HashMap<usize, &layout_ctx::FrameChange>,
    found: &mut std::collections::HashSet<usize>,
) -> Result<(), String> {
    if let Some(change) = animation_key_of(b).and_then(|key| changes.get(&key)) {
        found.insert(change.node);
        for (index, was, is) in &change.props {
            if animations::prop_value(&b.style, *index) != *was {
                return Err(format!("the box does not show the last `{}`", animations::prop_name(*index)));
            }
            match animations::prop_name(*index) {
                // The individual transforms compose into the same matrix
                // (`effective_transform`), so they come and go the same way.
                "transform" | "translate" | "rotate" | "scale" => {
                    let identity = |v: &animations::AnimValue| {
                        let mut s = rustkit_css::ComputedStyle::default();
                        animations::set_prop_value(&mut s, *index, v);
                        s.effective_transform().is_identity()
                    };
                    if identity(was) != identity(is) && b.children.iter().any(holds_fixed_or_sticky) {
                        return Err("a transform comes or goes over a fixed or sticky box".into());
                    }
                }
                "color" => {
                    let animations::AnimValue::Color(old) = was else { continue };
                    if let Some(why) = inherits_colour_elsewhere(b, change.node, old) {
                        return Err(why);
                    }
                }
                _ => {}
            }
        }
        if let Some((was, _)) = change.settled {
            if b.style.animation_settled_opacity != was {
                return Err("the box does not show the last settled opacity".into());
            }
        }
    }
    b.children.iter().try_for_each(|child| check_animation_frame(child, changes, found))
}

/// The first element under `b` (not under another element) that shows
/// the colour `old` it would inherit from element `node`.
pub(crate) fn inherits_colour_elsewhere(b: &LayoutBox, node: usize, old: &rustkit_css::Color) -> Option<String> {
    for child in &b.children {
        if element_box_of_other(child, node) {
            if child.style.color == *old {
                return Some("an element under it takes the colour".into());
            }
            continue;
        }
        if let Some(why) = inherits_colour_elsewhere(child, node, old) {
            return Some(why);
        }
    }
    None
}

/// LAT2: copy an animation frame's values onto the laid-out tree
/// (checked by `check_animation_frame`).
pub(crate) fn apply_animation_frame(b: &mut LayoutBox, changes: &HashMap<usize, &layout_ctx::FrameChange>) {
    if let Some(change) = animation_key_of(b).and_then(|key| changes.get(&key)) {
        for (index, was, is) in &change.props {
            animations::set_prop_value(&mut b.style, *index, is);
            if animations::prop_name(*index) == "color" {
                let (animations::AnimValue::Color(old), animations::AnimValue::Color(new)) = (was, is) else {
                    continue;
                };
                for_inherited_runs(b, change.node, &mut |run| {
                    if run.style.color == *old {
                        run.style.color = *new;
                    }
                });
            }
        }
        if let Some((_, is)) = change.settled {
            b.style.animation_settled_opacity = is;
        }
    }
    for child in &mut b.children {
        apply_animation_frame(child, changes);
    }
}

/// Unless `RUSTKIT_RESTYLE_REPAINT=0`: a pointer restyle that changes only
/// paint keeps the laid-out tree. Read once.
/// LPF1: the most relayouts the script restyle path sits out after writes that changed more than
/// paint (LPF3: reached only by misses in a row; a one-off miss sits out none).
pub(crate) const SCRIPT_RESTYLE_COOLDOWN: u32 = 60;
/// LPF1: relayouts in a row with no script paint write after which the kept tree is let go.
pub(crate) const SCRIPT_RESTYLE_IDLE: u32 = 8;
/// LPF1: past this many written elements a relayout takes the full build (the path walks every
/// written element's ancestors).
pub(crate) const SCRIPT_RESTYLE_MAX_WRITTEN: usize = 256;

/// LPF1's trust check, the one every script short path calls: the written elements to build alone,
/// or why the relayout is not one for the short path. Every cause is a script one; the dirty set,
/// built from the `MutationLog`, is not full (a mark with no log record makes it full:
/// `unlogged_mark`) and marks its elements for a new style and paint only; no scroll happened in
/// the task; and there are at most `SCRIPT_RESTYLE_MAX_WRITTEN` of them.
/// C2X-ROOT-CLASS-PAINT: an element the sheets say changes only paint (`PAINT_DECLARED`) may also
/// restyle its subtree. With the roots, whether every one of them is such an element.
pub(crate) fn script_restyle_roots(
    causes: &PendingCauses,
    dirty: Option<&restyle_invalidation::DirtySet>,
    scrolled_in_task: bool,
) -> Result<(Vec<usize>, bool), &'static str> {
    if causes.counts.is_empty()
        || !causes
            .counts
            .iter()
            .all(|(kind, _)| matches!(kind, "script_mutation" | "timer" | "observer_callback" | "scroll"))
    {
        return Err("cause");
    }
    let Some(dirty) = dirty else {
        return Err("no_set");
    };
    if dirty.full.is_some() {
        return Err("full");
    }
    if dirty.nodes.is_empty() {
        return Err("empty");
    }
    if dirty.nodes.len() > SCRIPT_RESTYLE_MAX_WRITTEN {
        return Err("too_many");
    }
    use restyle_invalidation::{PAINT, PAINT_DECLARED, STYLE, SUBTREE_STYLE};
    // #1825 R2: an element some other write marked too is not a paint-only write, whatever its bits.
    let declared = |node: &usize, bits: &u8| {
        bits & PAINT_DECLARED != 0
            && bits & !(STYLE | SUBTREE_STYLE | PAINT | PAINT_DECLARED) == 0
            && !dirty.undeclared.contains(node)
    };
    if !dirty.nodes.iter().all(|(node, bits)| bits & !(STYLE | PAINT) == 0 || declared(node, bits)) {
        return Err("not_paint");
    }
    if scrolled_in_task {
        return Err("scrolled");
    }
    let mut roots: Vec<usize> = dirty.nodes.keys().copied().collect();
    roots.sort_unstable();
    Ok((roots, dirty.nodes.iter().all(|(node, bits)| declared(node, bits))))
}

/// LPF1, tests only: turn the script-write restyle path off on this thread (`false`) or back on.
/// The last restyle short path's miss, tests only.
#[cfg(test)]
pub(crate) fn last_restyle_miss_for_test() -> String {
    LAST_RESTYLE_MISS.with(|why| why.borrow().clone())
}

thread_local! {
    /// RESTYLE-CHECK-CLONES, tests only in effect: the boxes the script restyle's short path has
    /// copied on this thread to compare or keep them (a box and everything under it counts each).
    pub(crate) static SCRIPT_RESTYLE_BOXES_CLONED: Cell<u64> = const { Cell::new(0) };
}

/// Counts `tree`'s boxes into [`SCRIPT_RESTYLE_BOXES_CLONED`] (a copy of it was made).
pub(crate) fn note_boxes_cloned(tree: &LayoutBox) {
    fn count(b: &LayoutBox) -> u64 {
        1 + b.children.iter().map(count).sum::<u64>()
    }
    if cfg!(test) {
        let n = count(tree);
        SCRIPT_RESTYLE_BOXES_CLONED.with(|c| c.set(c.get() + n));
    }
}

/// RESTYLE-CHECK-CLONES: the boxes the script restyle's short path has copied on this thread.
#[cfg(test)]
pub(crate) fn script_restyle_boxes_cloned_for_test() -> u64 {
    SCRIPT_RESTYLE_BOXES_CLONED.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    /// Replays a verifying retained build found wrong, over all builds on this thread, for tests.
    pub(crate) static RETAINED_MISMATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Element cascades run on this thread (`compute_style_for_element`), for tests.
    pub(crate) static CASCADES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Elements the builds on this thread walked into (the element arm of the build), for tests.
    pub(crate) static BUILT_ELEMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Children a restyle build on this thread skipped and recorded as a later sibling's earlier
    /// one (BOX-REBUILD-ON-STYLE), for tests.
    pub(crate) static SKIPPED_SIBLINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Builds this thread spliced into a kept box tree (PR 3), for tests.
    pub(crate) static SPLICES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Splices a `boxes-verify` build found different from the full build beside them, for tests.
    pub(crate) static SPLICE_MISMATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static RETAINED_STYLES_TEST: std::cell::Cell<Option<RetainedStyles>> = const { std::cell::Cell::new(None) };
}

/// Splices `boxes-verify` builds in this process found different from the full build beside them.
pub(crate) static SPLICE_DIFFERENCES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many splices `RUSTKIT_RETAINED_STYLES=boxes-verify` has found different from a full build in
/// this process: the number the batch gate reads (0 to turn `boxes` on). Each one is also logged
/// as an error, `Kept box tree: the splice differs from a full build`, with the running `total`.
pub fn splice_differences() -> usize {
    SPLICE_DIFFERENCES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Splices `boxes-verify` builds on this thread found different from a full build so far (tests).
#[cfg(test)]
pub(crate) fn splice_mismatches_for_test() -> usize {
    SPLICE_MISMATCHES.with(std::cell::Cell::get)
}

/// Builds this thread has spliced into a kept box tree so far, and why the last one that could
/// did not (tests).
#[cfg(test)]
pub(crate) fn splices_for_test() -> (usize, String) {
    (SPLICES.with(std::cell::Cell::get), LAST_SPLICE_MISS.with(|m| m.borrow().clone()))
}

/// Children this thread's restyle builds have skipped and recorded so far (tests). Its only
/// reader is `box_splice_style_tests`, a headless module.
#[cfg(all(test, feature = "headless"))]
pub(crate) fn skipped_siblings_for_test() -> usize {
    SKIPPED_SIBLINGS.with(std::cell::Cell::get)
}

/// Elements this thread's builds have walked into so far (tests).
#[cfg(test)]
pub(crate) fn built_elements_for_test() -> usize {
    BUILT_ELEMENTS.with(std::cell::Cell::get)
}

/// Replays verifying retained builds on this thread have found wrong so far (tests).
#[cfg(test)]
pub(crate) fn retained_mismatches_for_test() -> usize {
    RETAINED_MISMATCHES.with(std::cell::Cell::get)
}

/// Element cascades this thread has run so far (tests).
#[cfg(test)]
pub(crate) fn cascades_for_test() -> usize {
    CASCADES.with(std::cell::Cell::get)
}

/// TREE-REUSE: `RUSTKIT_RETAINED_STYLES` keeps each view's per-element styles from one build to
/// the next across script writes, and replays an element's style when nothing it depends on was
/// written: `on`, `verify` (cascade anyway and count the replays that would differ), or `off`
/// (default) (`docs/design/INCREMENTAL_RESTYLE.md` §3.3 item 1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RetainedStyles {
    Off,
    On,
    Verify,
    /// `On`, and the view keeps its last build's box tree too: a relayout builds the elements the
    /// writes reached and splices them into it (TREE-REUSE, `INCREMENTAL_RESTYLE.md` PR 3).
    Boxes,
    /// `Boxes`, checked: every element cascades (as `Verify`), and after each splice a full build
    /// runs beside it; the two box trees are compared and the first difference is logged and
    /// counted, and the full build's tree is the one laid out. The gate for turning `Boxes` on.
    BoxesVerify,
}

impl RetainedStyles {
    pub(crate) fn keeps_boxes(self) -> bool {
        matches!(self, RetainedStyles::Boxes | RetainedStyles::BoxesVerify)
    }

    pub(crate) fn verifies(self) -> bool {
        matches!(self, RetainedStyles::Verify | RetainedStyles::BoxesVerify)
    }
}

pub(crate) fn retained_styles_from(value: Option<&str>) -> RetainedStyles {
    match value {
        Some("on") | Some("1") => RetainedStyles::On,
        Some("verify") => RetainedStyles::Verify,
        Some("boxes") => RetainedStyles::Boxes,
        Some("boxes-verify") => RetainedStyles::BoxesVerify,
        _ => RetainedStyles::Off,
    }
}

#[cfg(test)]
thread_local! {
    /// Tests: `execute_script` leaves its writes for the test to flush
    /// (`Engine::flush_script_dom_writes`), so something can happen between a
    /// task's forced layout and its relayout (FORCED-LAYOUT-REUSE).
    pub(crate) static HOLD_SCRIPT_FLUSH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// MM-COUNT-CHANGE-FRAMES: `RUSTKIT_SCRIPT_SPLICE`: `on` (default), `verify` (a full build beside
/// every splice, the two compared, the full build's tree laid out) or `0`/`off`. Reaches only the
/// writes the script short path takes (`script_restyle_roots`) while `RUSTKIT_RETAINED_STYLES` is off.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ScriptSplice {
    Off,
    On,
    Verify,
}

pub(crate) fn script_splice_mode() -> ScriptSplice {
    #[cfg(test)]
    if let Some(mode) = SCRIPT_SPLICE_TEST.with(std::cell::Cell::get) {
        return mode;
    }
    env_once!(ScriptSplice, match std::env::var("RUSTKIT_SCRIPT_SPLICE").ok().as_deref() {
        Some("0") | Some("off") => ScriptSplice::Off,
        Some("verify") => ScriptSplice::Verify,
        _ => ScriptSplice::On,
    })
}

thread_local! {
    /// This relayout's splice roots are the script splice's (`script_splice_mode`), not a forced
    /// read's or a retained-styles mode's: its builds number elements in document order and
    /// `verify` checks them.
    pub(crate) static SCRIPT_SPLICE_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    pub(crate) static SCRIPT_SPLICE_TEST: std::cell::Cell<Option<ScriptSplice>> = const { std::cell::Cell::new(None) };
}

/// Run this thread's relayouts with the script splice `mode`; `None` goes back to the environment's.
#[cfg(test)]
pub(crate) fn set_script_splice_for_test(mode: Option<ScriptSplice>) {
    SCRIPT_SPLICE_TEST.with(|m| m.set(mode));
}

/// Whether `RUSTKIT_RETAINED_STYLES` is `off` (FORCED-LAYOUT-REUSE keeps no forced tree otherwise).
pub(crate) fn retained_styles_off() -> bool {
    retained_styles_mode() == RetainedStyles::Off
}

pub(crate) fn retained_styles_mode() -> RetainedStyles {
    #[cfg(test)]
    if let Some(mode) = RETAINED_STYLES_TEST.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<RetainedStyles> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| retained_styles_from(std::env::var("RUSTKIT_RETAINED_STYLES").ok().as_deref()))
}

/// Run this thread's builds with retained styles `mode`; `None` goes back to the environment's.
#[cfg(test)]
pub(crate) fn set_retained_styles_for_test(mode: Option<RetainedStyles>) {
    RETAINED_STYLES_TEST.with(|m| m.set(mode));
}

#[cfg(test)]
thread_local! {
    /// LPF1, tests only: script style writes take the full rebuild (the cross-check's other arm).
    pub(crate) static SCRIPT_RESTYLE_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_script_restyle_for_test(on: bool) {
    SCRIPT_RESTYLE_OFF.with(|off| off.set(!on));
}

/// Script restyle short path: always on in production; tests can turn it off
/// per thread via [`set_script_restyle_for_test`] for full-rebuild comparisons.
pub(crate) fn script_restyle_enabled() -> bool {
    #[cfg(test)]
    if SCRIPT_RESTYLE_OFF.with(std::cell::Cell::get) {
        return false;
    }
    true
}

thread_local! {
    /// LAT14: why the last animation frame on this thread needed a layout
    /// (`Engine::paint_animation_frame`'s miss), for the relayout line.
    pub(crate) static LAST_ANIMATION_MISS: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

thread_local! {
    /// Why the last pointer restyle on this thread was laid out in full
    /// (`restyle_needs_layout`, or the view was resized, or no tree was
    /// kept). Diagnostics.
    pub(crate) static LAST_RESTYLE_MISS: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// What a layout was built with ([`Engine::repaint_restyled`]): the state
/// the page was last PAINTED in. Anything `build_layout_for_view` reads
/// that can change without a relayout cause of its own belongs here, or
/// the short path compares two builds that both read the current value
/// and never paints the change.
pub(crate) struct LaidWith {
    /// The hovered and the pressed chain at that build.
    pub(crate) hover: Vec<usize>,
    pub(crate) active: Vec<usize>,
    /// The focused node (raw NodeId) at that build: a press or a click
    /// moves the focus with no relayout of its own, and the next relayout
    /// must paint the caret and the focus state.
    pub(crate) focused: Option<usize>,
    /// The page's focus chain and `:focus-visible` at that build (CH2.E22).
    pub(crate) focus_chain: Vec<usize>,
    pub(crate) focus_visible: bool,
    /// The view's width and height at that layout.
    pub(crate) size: (u32, u32),
}

/// The focus a build reads (CH2.E22): the control with the keys, and the
/// page's focus chain with its `:focus-visible`.
#[derive(Clone, PartialEq)]
pub(crate) struct Focused {
    pub(crate) control: Option<usize>,
    pub(crate) chain: Vec<usize>,
    pub(crate) visible: bool,
}

impl Focused {
    pub(crate) fn store(&self, with: &mut LaidWith) {
        with.focused = self.control;
        with.focus_chain = self.chain.clone();
        with.focus_visible = self.visible;
    }
}

/// A build of only the subtrees under `roots` (raw NodeIds), reached by
/// walking down `path`, the elements above them. The boxes are left in
/// `found` as their own build returns them, before their parent decides
/// what to do with them; the tree the build returns is not a page.
pub(crate) struct RestyleBuild {
    pub(crate) path: std::collections::HashSet<usize>,
    pub(crate) roots: std::collections::HashSet<usize>,
    /// For each element on `path`, how many of its children on `path` or in
    /// `roots` the build has still to reach: after the last one its other
    /// children are skipped, as nothing they hold is read under a root.
    pub(crate) pending: HashMap<usize, usize>,
    pub(crate) found: HashMap<usize, LayoutBox>,
    /// BOXES-DIFF: the roots in `found` whose box their parent's build drops (a full build has no
    /// box for them), and why a splice of this build must not be made, if it must not.
    pub(crate) dropped: std::collections::HashSet<usize>,
    pub(crate) refused: Option<&'static str>,
    /// The child nodes the build went into.
    pub(crate) walked: usize,
    /// The roots the build reached (#1791 R1 finding 1: one it did not reach has no fresh box,
    /// which the splice must not read as "the box went").
    pub(crate) reached: std::collections::HashSet<usize>,
}

#[cfg(test)]
thread_local! {
    /// #1855 R2, tests only: a restyle build skips its roots as if its walk had missed them (the
    /// way a plan's path and the build's walk can differ), to test what the caller does then.
    pub(crate) static RESTYLE_SKIP_ROOTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// LINKS-SLOW: the real time the content loop's clock kept from this turn (see
    /// [`Engine::pump_live_real_at`]).
    pub(crate) static LIVE_FRACTION_MS: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
    /// LINKS-SLOW part 2, diagnostics only (`HIWAVE_LINKS_TRACE`): this pump's first live turn's
    /// entry, and its timer slice's start and end ([`links_trace_take`]).
    pub(crate) static LINKS_TRACE: std::cell::Cell<[Option<std::time::Instant>; 3]> = const { std::cell::Cell::new([None; 3]) };
    pub(crate) static RESTYLE_BUILD: std::cell::RefCell<Option<RestyleBuild>> = const { std::cell::RefCell::new(None) };
    /// Why the last relayout that could splice into the kept box tree built in full (PR 3).
    pub(crate) static LAST_SPLICE_MISS: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// The relayout line's `splice=` (RETAINED-STYLES-SPLICE): `hit`, `miss:<why>`, or `-` when the
    /// relayout had no splice roots. Set by `spliced_build`, read and reset by `relayout`.
    pub(crate) static SPLICE_OUTCOME: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// The child nodes the last pointer restyle's two builds went into.
    pub(crate) static LAST_RESTYLE_WALKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Milliseconds of the last pointer restyle without layout: the two
    /// builds with the compare and the patch, the display list, the
    /// geometry snapshot, the render.
    pub(crate) static LAST_RESTYLE_SPLIT: std::cell::Cell<[f64; 4]> = const { std::cell::Cell::new([0.0; 4]) };
}

/// LINKS-SLOW part 2, diagnostics only: whether `HIWAVE_LINKS_TRACE` is set (read once).
pub(crate) fn links_trace_on() -> bool {
    env_once!(bool, std::env::var_os("HIWAVE_LINKS_TRACE").is_some())
}

/// LINKS-SLOW part 2, diagnostics only: the stamps the last pump left (its first live turn's
/// entry, its timer slice's start and end), cleared for the next.
pub(crate) fn links_trace_take() -> [Option<std::time::Instant>; 3] {
    LINKS_TRACE.with(|t| t.replace([None; 3]))
}

/// Whether the build in progress is a pointer restyle's partial build
/// (`repaint_restyled`): it builds the changed elements and what is under
/// them, and skips the rest of the page, which is all still there with
/// its style. `LayoutCtx::with_building` reads it so the animations' end
/// of build does not take the skipped elements for gone.
pub(crate) fn restyle_build_active() -> bool {
    RESTYLE_BUILD.with(|build| build.borrow().is_some())
}

/// What the build in progress does with `child` of `parent` (raw NodeIds):
/// nothing unless it is a [`RestyleBuild`] and `parent` is on its path.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum RestyleChild {
    /// An ordinary build, or a parent under a root: build the child.
    Build,
    /// Not above a root and not one: it has no box in this build.
    Skip,
    /// Above a root: walked for what is under it, its box dropped.
    Walk,
    /// A root: built, and its box kept in `found`.
    Root,
}

/// BOX-REBUILD-ON-STYLE: the index of the last of `children` (of `parent`) a build must reach. In a
/// restyle build under a parent on its path, the last child that is on the path or a root (after
/// it every child is skipped); otherwise the last child. Read only: `restyle_child` counts the
/// children it reaches down in `pending`, so this must not call it.
pub(crate) fn restyle_last_needed(parent: usize, children: &[Rc<rustkit_dom::Node>]) -> Option<usize> {
    RESTYLE_BUILD.with(|build| {
        let build = build.borrow();
        match build.as_ref() {
            Some(build) if build.path.contains(&parent) => children
                .iter()
                .rposition(|c| build.roots.contains(&c.id.raw()) || build.path.contains(&c.id.raw())),
            _ => children.len().checked_sub(1),
        }
    })
}

pub(crate) fn restyle_child(parent: usize, child: usize) -> RestyleChild {
    RESTYLE_BUILD.with(|build| {
        let mut build = build.borrow_mut();
        let Some(build) = build.as_mut() else {
            return RestyleChild::Build;
        };
        let what = if !build.path.contains(&parent) {
            RestyleChild::Build
        } else if build.roots.contains(&child) || build.path.contains(&child) {
            if let Some(left) = build.pending.get_mut(&parent) {
                *left = left.saturating_sub(1);
            }
            match build.roots.contains(&child) {
                #[cfg(test)]
                true if RESTYLE_SKIP_ROOTS.with(std::cell::Cell::get) => RestyleChild::Skip,
                true => {
                    build.reached.insert(child);
                    RestyleChild::Root
                }
                false => RestyleChild::Walk,
            }
        } else if build.pending.get(&parent).is_some_and(|left| *left > 0)
            && container_query::earlier_siblings_matter()
        {
            // The `@container` walk reads earlier siblings (a float in one
            // makes later containers unknown): a placeholder would hide it
            // and the root's queries would answer otherwise than in the
            // full build (#782 R2). Build the sibling; its box is dropped
            // with its parent's. Not one after the last child that leads to
            // a root, which the walk reads only after the roots, nor one
            // once a float is on record, which another cannot change
            // (#782 follow-up: each hover built the whole page twice).
            RestyleChild::Build
        } else {
            RestyleChild::Skip
        };
        if what != RestyleChild::Skip {
            build.walked += 1;
        }
        what
    })
}

/// The first box of `tree`, in tree order, that is the box of the node.
/// CH2.E7: what a point (in the bar's coordinates) is over on one bar.
pub(crate) fn spot_on_bar(bar: rustkit_layout::scroll::BarGeometry, x: f32, y: f32) -> Option<ScrollbarSpot> {
    let inside = |r: Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
    if !inside(bar.track) {
        return None;
    }
    let thumb = bar.thumb?;
    if inside(thumb) {
        return Some(ScrollbarSpot::Thumb(bar));
    }
    let before = match bar.orientation {
        rustkit_layout::ScrollbarOrientation::Vertical => y < thumb.y,
        rustkit_layout::ScrollbarOrientation::Horizontal => x < thumb.x,
    };
    Some(ScrollbarSpot::Track(bar, if before { -1.0 } else { 1.0 }))
}

/// CQ1: the content-box size of every size container in a laid-out tree
/// that the build met in a trusted frame (`trusted`), keyed by raw DOM node
/// id. An element's first box is its principal box. The block size is
/// kept only for `container-type: size`: an `inline-size` container's
/// height answers no query, so a change of it alone must not cost another
/// pass or a memo miss (#1070 R1 MED 1).
pub(crate) fn collect_container_sizes(
    b: &LayoutBox,
    trusted: &std::collections::HashSet<usize>,
    sizes: &mut container_query::MeasuredContainers,
) {
    if let Some(node) = b.node_id {
        if b.style.container_type != rustkit_css::ContainerType::Normal && trusted.contains(&node) {
            let c = b.dimensions.content;
            let block = if b.style.container_type == rustkit_css::ContainerType::Size {
                c.height
            } else {
                0.0
            };
            sizes.entry(node).or_insert((c.width, block));
        }
    }
    for child in &b.children {
        collect_container_sizes(child, trusted, sizes);
    }
}

/// CH2.E7: the width of the root's (the viewport's) styled scrollbar when
/// it shows, 0 when the root has none (the platform's overlay bar).
pub(crate) fn root_scrollbar_width(root: &LayoutBox) -> f32 {
    if matches!(root.style.overflow_y, rustkit_css::Overflow::Hidden | rustkit_css::Overflow::Clip) {
        return 0.0;
    }
    rustkit_layout::scroll::ScrollbarLook::of(&root.style).map_or(0.0, |look| look.thickness().0)
}

/// CH2.E7: the viewport's bar, in viewport coordinates (`viewport` is the
/// laid-out size), for the window as scrolled now.
pub(crate) fn root_scrollbar_bars(
    root: &LayoutBox,
    viewport: (u32, u32),
    scroll: (f32, f32),
    max: (f32, f32),
) -> Vec<rustkit_layout::scroll::BarGeometry> {
    let width = root_scrollbar_width(root);
    let shows = max.1 > 0.0 || root.style.overflow_y == rustkit_css::Overflow::Scroll;
    if width <= 0.0 || !shows || viewport.0 == 0 {
        return Vec::new();
    }
    let port = Rect::new(0.0, 0.0, viewport.0 as f32 - width, viewport.1 as f32);
    rustkit_layout::scroll::bar_geometry(port, (width, 0.0), (0.0, max.1), scroll)
}

/// Only the thumb moves on a scroll. Keep the page's Arc intact and
/// paint the viewport bars last, outside the page's scroll translation.
pub(crate) fn root_scrollbar_overlay(
    layout: Option<&LayoutBox>,
    viewport: (u32, u32),
    scroll: (f32, f32),
    max: (f32, f32),
) -> Option<Arc<[rustkit_layout::DisplayCommand]>> {
    use rustkit_layout::DisplayCommand;
    let root = layout?;
    let look = rustkit_layout::scroll::ScrollbarLook::of(&root.style)?;
    let bars = root_scrollbar_bars(root, viewport, scroll, max);
    if bars.is_empty() {
        return None;
    }
    let mut commands = rustkit_layout::scroll::paint_bars(
        look,
        &bars,
        root.scrollbar_thumb_hovered.get(),
        16.0,
    );
    commands.insert(0, DisplayCommand::PushViewportFixed);
    commands.push(DisplayCommand::PopViewportFixed);
    Some(commands.into())
}

/// The build a set of written elements needs: the topmost of them (`roots`), the elements above
/// them (`path`), and for each of those how many of its children on the way down the build has to
/// reach (`pending`). Refused when a written element left the document or the root element or
/// body was written (they have no box of their own to put back).
pub(crate) struct RestylePlan {
    pub(crate) roots: Vec<usize>,
    pub(crate) path: std::collections::HashSet<usize>,
    pub(crate) pending: HashMap<usize, usize>,
}

/// RETAINED-STYLES-SPLICE cluster B: the elements of `log` under which identity selectors may have
/// changed with no restyle: those whose class or id was written (their own segment, or `#id`), and
/// parents whose children changed (their children's `:nth-of-type` segments).
pub(crate) fn identity_roots(log: &rustkit_bindings::MutationLog) -> Vec<usize> {
    let mut roots = Vec::new();
    for record in &log.records {
        let root = match (record.kind, record.attr.as_deref()) {
            (rustkit_bindings::MutationKind::Attribute, Some(name)) if name.eq_ignore_ascii_case("class") || name.eq_ignore_ascii_case("id") => {
                record.node
            }
            (rustkit_bindings::MutationKind::ChildList, _) => record.node,
            _ => continue,
        };
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// Cluster B: set the identity selector of every box in `tree` whose element is at or under one of
/// `roots`, as a full build spells it (`child_selector_segments`, `child_selector_path`,
/// `reported_selector`, from `body` down the flat tree). Elements outside `body` carry no identity.
pub(crate) fn refresh_identities(tree: &mut LayoutBox, document: &Document, roots: &[usize]) {
    if roots.is_empty() {
        return;
    }
    let Some(body) = document.body() else {
        return;
    };
    let mut selectors: HashMap<usize, String> = HashMap::new();
    fn walk(node: &Rc<Node>, path: &str, foreign: bool, out: &mut HashMap<usize, String>) {
        let mut children_foreign = foreign;
        if let NodeType::Element { tag_name, attributes, .. } = &node.node_type {
            out.insert(node.id.raw(), Engine::reported_selector(path, attributes));
            children_foreign = foreign || Engine::enters_foreign_content(&tag_name.to_lowercase());
        }
        // The flat tree, as the build walks it and spells its paths (#1791 R1 finding 2): a
        // host's shadow children, a slot's assigned nodes.
        let children = node.flat_children();
        let segments = Engine::child_selector_segments(&children, children_foreign);
        for (i, child) in children.iter().enumerate() {
            let child_path = Engine::child_selector_path(path, segments.get(i).and_then(|s| s.as_deref()));
            if !child_path.is_empty() {
                walk(child, &child_path, children_foreign, out);
            }
        }
    }
    for root in roots {
        let Some(node) = document.get_node(rustkit_dom::NodeId::new(*root)) else {
            continue;
        };
        if selectors.contains_key(root) {
            continue;
        }
        // The path from body down to the root, as the build spells it.
        let mut chain = vec![node.clone()];
        let mut at = flat_parent(&node);
        let mut under_body = node.id == body.id;
        while let Some(p) = at {
            if p.id == body.id {
                under_body = true;
                break;
            }
            at = flat_parent(&p);
            chain.push(p);
        }
        if !under_body {
            continue;
        }
        // `foreign`: the children of `parent` are SVG or MathML content.
        let (mut path, mut foreign, mut parent) = ("body".to_string(), false, body.clone());
        let mut node_foreign = false;
        if node.id != body.id {
            for step in chain.iter().rev() {
                let children = parent.flat_children();
                let segments = Engine::child_selector_segments(&children, foreign);
                let Some(i) = children.iter().position(|c| c.id == step.id) else {
                    path.clear();
                    break;
                };
                path = Engine::child_selector_path(&path, segments.get(i).and_then(|s| s.as_deref()));
                if path.is_empty() {
                    break;
                }
                node_foreign = foreign;
                let tag = step.tag_name().map(|t| t.to_ascii_lowercase()).unwrap_or_default();
                foreign = foreign || Engine::enters_foreign_content(&tag);
                parent = step.clone();
            }
        }
        if path.is_empty() {
            continue;
        }
        walk(&node, &path, node_foreign, &mut selectors);
    }
    fn set(b: &mut LayoutBox, selectors: &HashMap<usize, String>) {
        if let (Some(identity), Some(raw)) = (b.identity.as_mut(), b.node_id) {
            if let Some(selector) = selectors.get(&raw) {
                if identity.selector != *selector {
                    Arc::make_mut(identity).selector = selector.clone();
                }
            }
        }
        for c in b.children.iter_mut() {
            set(c, selectors);
        }
    }
    set(tree, &selectors);
}

/// RETAINED-STYLES-SPLICE cluster A: the ancestor whose one box draws the element `raw`, when one
/// does: the outermost `<svg>` above it (an inline SVG is one image box, keyed by the markup of its
/// whole subtree, `<foreignObject>` content included), else the `<select>` above an `<option>` or
/// `<optgroup>` (the select draws their labels). `None`: the element's own box, if any, is it.
pub(crate) fn drawing_ancestor(document: &Document, raw: usize) -> Option<usize> {
    let node = document.get_node(rustkit_dom::NodeId::new(raw))?;
    let mut svg = None;
    let mut select = None;
    let mut at = flat_parent(&node);
    while let Some(p) = at {
        match p.tag_name().map(|t| t.to_ascii_lowercase()).as_deref() {
            Some("svg") => svg = Some(p.id.raw()),
            Some("select") if select.is_none() => select = Some(p.id.raw()),
            _ => {}
        }
        at = flat_parent(&p);
    }
    svg.or(select)
}

/// `node`'s parent in the flat tree (rustkit-dom `flat_children`), the tree the build walks: the
/// slot it is assigned to, a shadow root's host for the shadow root's children, else its parent.
/// `None` above the root, and for a host's child no slot takes (it is not drawn).
pub(crate) fn flat_parent(node: &Rc<Node>) -> Option<Rc<Node>> {
    let parent = node.parent()?;
    if parent.is_shadow_root() {
        return parent.shadow_host();
    }
    if parent.shadow_root().is_some() {
        return node.assigned_slot();
    }
    Some(parent)
}

pub(crate) fn restyle_plan(document: &Document, written: &[usize]) -> Result<RestylePlan, &'static str> {
    let body = document.body().map(|body| body.id.raw());
    let mut above: HashMap<usize, Vec<usize>> = HashMap::new();
    for raw in written {
        let Some(node) = document.get_node(rustkit_dom::NodeId::new(*raw)) else {
            return Err("a written element left the document");
        };
        // Up the flat tree, the one the build walks down (#1791 R1 finding 1: a slotted subtree's
        // DOM parents lead to the host, and the build goes from the host to its shadow root's
        // slot, so a plan along them was never reached).
        let mut chain = Vec::new();
        let mut parent = flat_parent(&node);
        while let Some(p) = parent {
            chain.push(p.id.raw());
            parent = flat_parent(&p);
        }
        above.insert(*raw, chain);
    }
    let written_set: std::collections::HashSet<usize> = written.iter().copied().collect();
    let roots: Vec<usize> = written
        .iter()
        .copied()
        .filter(|raw| !above[raw].iter().any(|up| written_set.contains(up)))
        .collect();
    let mut path = std::collections::HashSet::new();
    for root in &roots {
        // The root element and body have no box of their own to patch.
        if !body.is_some_and(|body| above[root].contains(&body)) {
            return Err("the root element or body was written");
        }
        path.extend(above[root].iter().copied());
    }
    let mut pending: HashMap<usize, usize> = HashMap::new();
    let mut steps = std::collections::HashSet::new();
    for root in &roots {
        let mut child = *root;
        for parent in &above[root] {
            if steps.insert((*parent, child)) {
                *pending.entry(*parent).or_insert(0) += 1;
            }
            child = *parent;
        }
    }
    Ok(RestylePlan { roots, path, pending })
}

/// Where two box trees as built (before layout) first differ, as the path of child indices to it
/// and what differs; `None` when they are the same box for box, element numbers included (#1247 R1
/// item 3: they are document order, and a splice must number its boxes as a full build would).
pub(crate) fn first_box_difference(a: &LayoutBox, b: &LayoutBox, path: &mut Vec<usize>) -> Option<String> {
    let at = |path: &[usize], what: String| format!("at {path:?} (node {:?}): {what}", a.node_id);
    if a.node_id != b.node_id {
        return Some(at(path, format!("node {:?} vs {:?}", a.node_id, b.node_id)));
    }
    if !same_computed_style(&a.style, &b.style) {
        return Some(at(path, "style".to_string()));
    }
    let shallow = |x: &LayoutBox| {
        let mut x = x.clone();
        x.children.clear();
        x.style = ComputedStyle::new().into();
        format!("{x:?}")
    };
    let (sa, sb) = (shallow(a), shallow(b));
    if sa != sb {
        return Some(at(
            path,
            format!("box fields differ: {}", differing_fields(&sa, &sb)),
        ));
    }
    if a.children.len() != b.children.len() {
        let kids = |x: &LayoutBox| {
            x.children
                .iter()
                .map(|c| match (c.node_id, c.identity.as_ref()) {
                    (Some(n), Some(i)) => format!("{n}:{}", i.tag),
                    (Some(n), None) => format!("{n}"),
                    (None, _) => format!("anon {:?}", c.box_type),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        return Some(at(
            path,
            format!(
                "{} children vs {}: [{}] vs [{}]",
                a.children.len(),
                b.children.len(),
                kids(a),
                kids(b)
            ),
        ));
    }
    for (i, (ca, cb)) in a.children.iter().zip(&b.children).enumerate() {
        path.push(i);
        if let Some(difference) = first_box_difference(ca, cb, path) {
            return Some(difference);
        }
        path.pop();
    }
    None
}

/// Each top-level field of two boxes' shallow `Debug` text (`LayoutBox { a: .., b: .. }`) that
/// differs, as `name: left vs right` (BOXES-DIFF: the log names every differing field of the first
/// differing box, not only that it differs).
pub(crate) fn differing_fields(a: &str, b: &str) -> String {
    fn fields(s: &str) -> Vec<&str> {
        let body = s
            .find('{')
            .map_or(s, |open| &s[open + 1..s.len().saturating_sub(1)]);
        let (mut out, mut depth, mut quoted, mut escaped, mut start) =
            (Vec::new(), 0i32, false, false, 0);
        for (i, c) in body.char_indices() {
            if quoted {
                match c {
                    _ if escaped => escaped = false,
                    '\\' => escaped = true,
                    '"' => quoted = false,
                    _ => {}
                }
                continue;
            }
            match c {
                '"' => quoted = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(body[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        out.push(body[start..].trim());
        out.retain(|f| !f.is_empty());
        out
    }
    let (fa, fb) = (fields(a), fields(b));
    if fa.len() != fb.len() {
        return format!("{a} vs {b}");
    }
    fa.iter()
        .zip(&fb)
        .filter(|(x, y)| x != y)
        .map(|(x, y)| match (x.split_once(": "), y.split_once(": ")) {
            (Some((name, left)), Some((other, right))) if name == other => {
                format!("{name}: {left} vs {right}")
            }
            _ => format!("{x} vs {y}"),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// A spliced tree's element numbers, as a full build gives them (#1247 R1 item 3). A full build
/// numbers each element's box as it builds it, before its children (`attach_identity`), so in the
/// order of the tree; a box split in two (an inline around a block) shares its element's number.
/// Each number met is given the next one in that order, and a number met again its first one. The
/// numbers on entry must tell elements apart (`number_spliced_boxes`). The layout memo, the
/// intrinsic-size cache, the incremental layout's comparison and the grid read these numbers:
/// renumbered, they read what a full build would give them. boxes-verify compares them.
pub(crate) fn number_in_document_order(tree: &mut LayoutBox) {
    fn walk(b: &mut LayoutBox, seen: &mut HashMap<usize, usize>) {
        if let Some(identity) = b.identity() {
            let next = seen.len() + 1;
            let number = *seen.entry(identity.element_id).or_insert(next);
            b.renumber(number);
        }
        for c in b.children.iter_mut() {
            walk(c, seen);
        }
    }
    walk(tree, &mut HashMap::new());
}

/// The largest element number in `tree`.
pub(crate) fn max_element_id(tree: &LayoutBox) -> usize {
    tree.children
        .iter()
        .map(max_element_id)
        .fold(tree.element_id().unwrap_or(0), usize::max)
}

/// A spliced subtree's element numbers: a build of a few elements numbers them from 1, so each box
/// takes the number its kept box had (`adopt_build_ids`) and any other one a number no box in the
/// tree has.
pub(crate) fn number_spliced_boxes(fresh: &mut LayoutBox, kept: Option<&LayoutBox>, next: &mut usize) {
    fn mark(b: &mut LayoutBox) {
        b.renumber(usize::MAX);
        b.children.iter_mut().for_each(mark);
    }
    fn fill(b: &mut LayoutBox, next: &mut usize) {
        if b.identity().is_some_and(|identity| identity.element_id == usize::MAX) {
            b.renumber(*next);
            *next += 1;
        }
        for c in b.children.iter_mut() {
            fill(c, next);
        }
    }
    mark(fresh);
    if let Some(kept) = kept {
        adopt_build_ids(fresh, kept);
    }
    fill(fresh, next);
}

/// Whether the kept tree has boxes of `root`'s element or its DOM descendants outside the first box
/// of `root` (`box_of_node`): the pieces of an inline split around a block or a `<br>`, and the boxes
/// hoisted between them. A node the document no longer has answers true (no splice).
pub(crate) fn kept_boxes_outside_the_root(
    tree: &LayoutBox,
    document: &Document,
    root: usize,
    counts: &mut Option<rustkit_layout::hashers::FxHashMap<usize, usize>>,
) -> bool {
    fn index(b: &LayoutBox, counts: &mut rustkit_layout::hashers::FxHashMap<usize, usize>) {
        if let Some(raw) = b.node_id {
            *counts.entry(raw).or_default() += 1;
        }
        for child in &b.children {
            index(child, counts);
        }
    }
    fn collect(node: &rustkit_dom::Node, ids: &mut std::collections::HashSet<usize>) {
        ids.insert(node.id.raw());
        for child in node.children() {
            collect(&child, ids);
        }
    }
    fn count(b: &LayoutBox, ids: &std::collections::HashSet<usize>) -> usize {
        usize::from(b.node_id.is_some_and(|n| ids.contains(&n)))
            + b.children.iter().map(|c| count(c, ids)).sum::<usize>()
    }
    let Some(node) = document.get_node(rustkit_dom::NodeId::new(root)) else {
        return true;
    };
    let counts = counts.get_or_insert_with(|| {
        let mut counts = Default::default();
        index(tree, &mut counts);
        counts
    });
    let mut ids = std::collections::HashSet::new();
    collect(&node, &mut ids);
    let inside = box_of_node(tree, root).map_or(0, |k| count(k, &ids));
    ids.iter().filter_map(|id| counts.get(id)).sum::<usize>() != inside
}

/// MM-STYLE-WRITE-NO-MOVE, tests only: the boxes `box_of_node` and `box_of_node_mut` have looked at.
#[cfg(test)]
thread_local! {
    pub(crate) static BOX_LOOKUP_VISITS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn box_lookup_visits_for_test() -> u64 {
    BOX_LOOKUP_VISITS.with(|c| c.get())
}

pub(crate) fn box_of_node(tree: &LayoutBox, raw: usize) -> Option<&LayoutBox> {
    #[cfg(test)]
    BOX_LOOKUP_VISITS.with(|c| c.set(c.get() + 1));
    if tree.node_id == Some(raw) {
        return Some(tree);
    }
    tree.children.iter().find_map(|child| box_of_node(child, raw))
}

/// MM-STYLE-WRITE-NO-MOVE: where in `tree` (child indices from its root) the first box of each of
/// `wanted` is, in the order [`box_of_node`] finds it, from one walk that stops when all are found.
pub(crate) fn box_paths(tree: &LayoutBox, wanted: &HashSet<usize>) -> HashMap<usize, Vec<usize>> {
    fn walk(b: &LayoutBox, wanted: &HashSet<usize>, path: &mut Vec<usize>, out: &mut HashMap<usize, Vec<usize>>) {
        #[cfg(test)]
        BOX_LOOKUP_VISITS.with(|c| c.set(c.get() + 1));
        if let Some(id) = b.node_id.filter(|id| wanted.contains(id)) {
            out.entry(id).or_insert_with(|| path.clone());
        }
        for (i, child) in b.children.iter().enumerate() {
            if out.len() == wanted.len() {
                return;
            }
            path.push(i);
            walk(child, wanted, path, out);
            path.pop();
        }
    }
    let mut out = HashMap::new();
    walk(tree, wanted, &mut Vec::new(), &mut out);
    out
}

pub(crate) fn box_at<'a>(tree: &'a LayoutBox, path: &[usize]) -> &'a LayoutBox {
    path.iter().fold(tree, |b, i| &b.children[*i])
}

pub(crate) fn box_at_mut<'a>(tree: &'a mut LayoutBox, path: &[usize]) -> &'a mut LayoutBox {
    path.iter().fold(tree, |b, i| &mut b.children[*i])
}

pub(crate) fn box_of_node_mut(tree: &mut LayoutBox, raw: usize) -> Option<&mut LayoutBox> {
    #[cfg(test)]
    BOX_LOOKUP_VISITS.with(|c| c.set(c.get() + 1));
    if tree.node_id == Some(raw) {
        return Some(tree);
    }
    tree.children.iter_mut().find_map(|child| box_of_node_mut(child, raw))
}

/// What the build gives a box besides its style and its children.
/// LPF2: a transform that stays a transform, or an opacity that stays below 1 (or stays 1), is
/// paint: the box keeps its stacking context and its containing block for fixed and absolute
/// descendants (Chrome, `transform_paint_probe_cft148.json`), and layout reads neither (the painter
/// does, from the style). One that comes or goes is not: it falls to [`restyle_needs_layout`].
pub(crate) fn keeps_what_it_establishes(kept: &ComputedStyle, fresh: &ComputedStyle) -> bool {
    kept.transform.ops.is_empty() == fresh.transform.ops.is_empty() && (kept.opacity < 1.0) == (fresh.opacity < 1.0)
}

/// [`restyle_needs_layout`] for a script write (LPF2): where a box keeps what it establishes, its
/// transform, transform origin and opacity are compared as paint.
///
/// RESTYLE-CHECK-CLONES: compared in place, box by box; nothing is copied unless a box's style
/// needs layout, and then only to name the property on the way to a full build.
pub(crate) fn script_restyle_needs_layout(kept: &LayoutBox, fresh: &LayoutBox) -> Option<String> {
    if !built_alike(kept, fresh) {
        return Some("boxes".to_string());
    }
    if !script_paint_only(&kept.style, &fresh.style) {
        return Some(script_restyle_reason(kept, fresh));
    }
    if kept.children.len() != fresh.children.len() {
        return Some("boxes".to_string());
    }
    kept.children
        .iter()
        .zip(&fresh.children)
        .find_map(|(kept, fresh)| script_restyle_needs_layout(kept, fresh))
}

/// Whether `fresh` differs from `kept` only in paint, where a transform, transform origin or opacity
/// that keeps what the box establishes is paint too (LPF2). The style is copied only when one of
/// those three differs.
pub(crate) fn script_paint_only(kept: &ComputedStyle, fresh: &ComputedStyle) -> bool {
    let masks = keeps_what_it_establishes(kept, fresh)
        && (kept.transform != fresh.transform
            || kept.transform_origin != fresh.transform_origin
            || kept.opacity != fresh.opacity);
    if !masks {
        return kept.differs_only_in_paint(fresh);
    }
    let mut masked = fresh.clone();
    masked.transform = kept.transform.clone();
    masked.transform_origin = kept.transform_origin.clone();
    masked.opacity = kept.opacity;
    kept.differs_only_in_paint(&masked)
}

/// HOVER-FULL-REBUILD: whether a pointer restyle changed more than paint, where a transform that
/// stays a transform (LPF2) and any opacity are paint. Opacity is read by no layout step: the
/// stacking context one below 1 makes is the painter's (`child_forms_stacking_context`, built
/// again from the patched boxes after `forget_hit_overflow`), and it is no containing block.
pub(crate) fn pointer_restyle_needs_layout(kept: &LayoutBox, fresh: &LayoutBox) -> bool {
    if !built_alike(kept, fresh) || kept.children.len() != fresh.children.len() {
        return true;
    }
    let (k, f) = (&kept.style, &fresh.style);
    let paint = if k.transform == f.transform && k.transform_origin == f.transform_origin && k.opacity == f.opacity {
        k.differs_only_in_paint(f)
    } else {
        let mut masked = f.clone();
        masked.opacity = k.opacity;
        if k.transform.ops.is_empty() == f.transform.ops.is_empty() {
            masked.transform = k.transform.clone();
            masked.transform_origin = k.transform_origin.clone();
        }
        k.differs_only_in_paint(&masked)
    };
    !paint
        || kept
            .children
            .iter()
            .zip(&fresh.children)
            .any(|(kept, fresh)| pointer_restyle_needs_layout(kept, fresh))
}

/// Why a box's style needs layout, for the miss line: [`restyle_needs_layout`] on copies of the two
/// boxes without their children, with what [`script_paint_only`] counts as paint masked. Only on the
/// way to a full build.
pub(crate) fn script_restyle_reason(kept: &LayoutBox, fresh: &LayoutBox) -> String {
    note_boxes_cloned(fresh);
    let mut masked = fresh.clone();
    masked.children.clear();
    if keeps_what_it_establishes(&kept.style, &fresh.style) {
        masked.style.transform = kept.style.transform.clone();
        masked.style.transform_origin = kept.style.transform_origin.clone();
        masked.style.opacity = kept.style.opacity;
    }
    note_boxes_cloned(kept);
    let mut shallow = kept.clone();
    shallow.children.clear();
    restyle_needs_layout(&shallow, &masked).unwrap_or_else(|| "style".to_string())
}

/// LPF1 R1: copy onto `laid` every box's paint from `fresh` (one shape), whether or not it differs
/// from the kept tree: the pointer restyle and paint-only animation frames patch the laid-out
/// tree's paint without the kept tree, so only the fresh build says what is painted now. The kept
/// tree answers only whether more than paint changed, which those paths never change.
pub(crate) fn copy_all_paint(laid: &mut LayoutBox, fresh: &LayoutBox) {
    if let (BoxType::Image { url, .. }, BoxType::Image { url: is, .. }) = (&mut laid.box_type, &fresh.box_type) {
        if url != is {
            *url = is.clone();
        }
    }
    laid.style.copy_paint_only(&fresh.style);
    // The class list in the identity's selector (#1825 R1, `declared_restyle_needs_layout`).
    if laid.identity != fresh.identity {
        laid.identity = fresh.identity.clone();
    }
    laid.focused_caret = fresh.focused_caret;
    laid.focused_selection = fresh.focused_selection.clone();
    for (laid, fresh) in laid.children.iter_mut().zip(&fresh.children) {
        copy_all_paint(laid, fresh);
    }
}

/// LPF2: copy the transform, its origin and the opacity of every box of `fresh` onto `laid` (one
/// shape), after `copy_changed_paint`; [`script_restyle_needs_layout`] let only boxes that keep
/// what they establish differ in them.
pub(crate) fn copy_transform_and_opacity(laid: &mut LayoutBox, fresh: &LayoutBox) {
    laid.style.transform = fresh.style.transform.clone();
    laid.style.transform_origin = fresh.style.transform_origin.clone();
    laid.style.opacity = fresh.style.opacity;
    for (laid, fresh) in laid.children.iter_mut().zip(&fresh.children) {
        copy_transform_and_opacity(laid, fresh);
    }
}

/// LPF1: `fresh` (a build of a few elements) takes the element numbers `kept` (the full build) gave
/// the same boxes, where the two have one shape; the build-order numbers are all that differ.
pub(crate) fn adopt_build_ids(fresh: &mut LayoutBox, kept: &LayoutBox) {
    if fresh.node_id != kept.node_id {
        return;
    }
    fresh.element_id = kept.element_id;
    if let Some(k) = kept.identity() {
        fresh.renumber(k.element_id);
    }
    if fresh.children.len() == kept.children.len() {
        for (f, k) in fresh.children.iter_mut().zip(&kept.children) {
            adopt_build_ids(f, k);
        }
    }
}

pub(crate) fn built_alike(a: &LayoutBox, b: &LayoutBox) -> bool {
    built_alike_with(a, b, true)
}

/// #1825 R1: [`script_restyle_needs_layout`] for the whole-page paint path of a class written on
/// the root element or body. The boxes' identities name their classes (`html > body.dark`) for
/// the oracle joins; layout reads none of it, so only the element and the tag must agree
/// (`copy_all_paint` takes the new identity).
pub(crate) fn declared_restyle_needs_layout(kept: &LayoutBox, fresh: &LayoutBox) -> Option<String> {
    if !built_alike_with(kept, fresh, false) {
        return Some("boxes".to_string());
    }
    // Most boxes of a page keep their style: compared in place, with no copy.
    if kept.style != fresh.style && !script_paint_only(&kept.style, &fresh.style) {
        return Some(script_restyle_reason(kept, fresh));
    }
    kept.children
        .iter()
        .zip(&fresh.children)
        .find_map(|(kept, fresh)| declared_restyle_needs_layout(kept, fresh))
}

/// [`built_alike`]; with `identity_exact` false the identities' selectors may differ.
pub(crate) fn built_alike_with(a: &LayoutBox, b: &LayoutBox, identity_exact: bool) -> bool {
    // CH2.E19: an inline svg whose markup changed only in author paint
    // (another key, the same natural size) is the same box: the new icon
    // is a paint change (`copy_changed_paint` takes its key).
    let box_type = |x: &LayoutBox| match &x.box_type {
        BoxType::Image { url, natural_width, natural_height } if url.starts_with("inline-svg:") => {
            format!("InlineSvg {natural_width:?} {natural_height:?}")
        }
        other => format!("{other:?}"),
    };
    let rest = |x: &LayoutBox| {
        format!(
            "{:?}",
            (
                box_type(x),
                &x.offsets,
                &x.stacking_context,
                &x.root_element_height,
                &x.table_span,
                &x.float,
                &x.clear,
            )
        )
    };
    a.node_id == b.node_id
        && a.children.len() == b.children.len()
        && a.position == b.position
        && a.z_index == b.z_index
        && a.element_id == b.element_id
        && match identity_exact {
            true => a.identity == b.identity,
            false => {
                a.identity.as_ref().map(|i| (i.element_id, &i.tag)) == b.identity.as_ref().map(|i| (i.element_id, &i.tag))
            }
        }
        && a.link_href == b.link_href
        // The caret and selection of a focused control are painted, not
        // laid out (CH2.E22): `copy_changed_paint` takes them.
        && a.text_sources == b.text_sources
        && rest(a) == rest(b)
}

/// Why a tree as built (not laid out) cannot take the layout of `kept`:
/// a box of it is not the box `kept` has there ("boxes"), or its style
/// differs in a property that is not paint ("style: <the first one>").
/// `None` when the two are the same boxes with styles that differ, if at
/// all, only in paint properties.
pub(crate) fn restyle_needs_layout(kept: &LayoutBox, fresh: &LayoutBox) -> Option<String> {
    if !built_alike(kept, fresh) {
        return Some("boxes".to_string());
    }
    if !kept.style.differs_only_in_paint(&fresh.style) {
        // Named for the log only, on the way to a full layout.
        // Paint properties are masked first (as `differs_only_in_paint` does), so the field
        // named is one that needs layout, not the first paint property that also changed.
        let mut masked = fresh.style.clone();
        masked.copy_paint_only(&kept.style);
        let (a, b) = (format!("{:#?}", kept.style), format!("{masked:#?}"));
        // The pretty form has one top-level field per four-space line.
        let mut field = "?";
        for (a, b) in a.lines().zip(b.lines()) {
            if a.starts_with("    ") && !a.starts_with("     ") {
                field = a.trim().split(':').next().unwrap_or("?");
            }
            if a != b {
                break;
            }
        }
        return Some(format!("style: {field}"));
    }
    kept.children
        .iter()
        .zip(&fresh.children)
        .find_map(|(kept, fresh)| restyle_needs_layout(kept, fresh))
}

/// Whether a laid-out tree still has the boxes of the tree it was laid out
/// from, in their places: layout wrote sizes into them and moved none.
pub(crate) fn same_shape(laid: &LayoutBox, fresh: &LayoutBox) -> bool {
    laid.node_id == fresh.node_id
        && laid.children.len() == fresh.children.len()
        && std::mem::discriminant(&laid.box_type) == std::mem::discriminant(&fresh.box_type)
        && laid
            .children
            .iter()
            .zip(&fresh.children)
            .all(|(laid, fresh)| same_shape(laid, fresh))
}

/// Copy onto `laid` the paint properties of every box whose paint changed
/// between `kept` and `fresh` (three trees of one shape), and every box's
/// custom property set. Layout writes resolved values into a laid-out
/// box's style, so the style is not replaced whole.
pub(crate) fn copy_changed_paint(laid: &mut LayoutBox, kept: &LayoutBox, fresh: &LayoutBox) {
    // An inline svg painted from another key (CH2.E19, `built_alike`).
    if let (BoxType::Image { url: was, .. }, BoxType::Image { url: is, .. }) = (&kept.box_type, &fresh.box_type) {
        if was != is {
            if let BoxType::Image { url, .. } = &mut laid.box_type {
                *url = is.clone();
            }
        }
    }
    if kept.style.same_paint(&fresh.style) {
        laid.style.custom_properties = fresh.style.custom_properties.clone();
    } else {
        laid.style.copy_paint_only(&fresh.style);
    }
    laid.focused_caret = fresh.focused_caret;
    laid.focused_selection = fresh.focused_selection.clone();
    for ((laid, kept), fresh) in laid.children.iter_mut().zip(&kept.children).zip(&fresh.children) {
        copy_changed_paint(laid, kept, fresh);
    }
}

/// Count the boxes of `kept` that differ from the box at the same place in
/// `fresh`; a box with a different number of children counts once.
pub(crate) fn count_tree_differences(kept: &LayoutBox, fresh: &LayoutBox, differences: &mut usize) {
    let shallow = |b: &LayoutBox| {
        format!(
            "{:?}",
            (
                (&b.box_type, &b.dimensions, &b.position, &b.offsets, &b.float, &b.clear),
                (b.z_index, &b.stacking_context, &b.viewport, &b.sticky_state, &b.element_id),
                (&b.identity, &b.link_href, &b.focused_caret, &b.node_id, &b.text_lines),
                (&b.focused_selection, &b.text_sources),
                (&b.text_flow_first_offset, &b.root_element_height, b.children.len()),
            )
        )
    };
    if shallow(kept) != shallow(fresh) || !same_computed_style(&kept.style, &fresh.style) {
        *differences += 1;
    }
    for (kept, fresh) in kept.children.iter().zip(&fresh.children) {
        count_tree_differences(kept, fresh, differences);
    }
}

/// The positioning a layout box takes from its computed style.
pub(crate) struct BoxPositioning {
    pub(crate) position: Position,
    /// Top/right/bottom/left px offsets and z-index, for a positioned box.
    pub(crate) offsets: Option<([Option<f32>; 4], i32)>,
    pub(crate) float: rustkit_css::Float,
    pub(crate) clear: rustkit_css::Clear,
}
