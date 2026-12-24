use super::*;

/// Compose two page-space affines: `outer ∘ inner`.
///
/// Same [a, b, c, d, e, f] convention as `TransformList::to_matrix` — a point
/// maps to `(a·x + c·y + e, b·x + d·y + f)`.
pub(crate) fn compose_affine(outer: [f32; 6], inner: [f32; 6]) -> [f32; 6] {
    [
        outer[0] * inner[0] + outer[2] * inner[1],
        outer[1] * inner[0] + outer[3] * inner[1],
        outer[0] * inner[2] + outer[2] * inner[3],
        outer[1] * inner[2] + outer[3] * inner[3],
        outer[0] * inner[4] + outer[2] * inner[5] + outer[4],
        outer[1] * inner[4] + outer[3] * inner[5] + outer[5],
    ]
}

/// The document URL after a navigate response (HTML + Fetch fragment rule):
/// the last hop wins when there was a redirect; the request's fragment is
/// kept when the last hop has none. No redirect leaves the request alone.
pub(crate) fn url_after_redirects(requested: &Url, response_url: &Url, had_redirects: bool) -> Url {
    if response_url != requested && had_redirects {
        let mut last = response_url.clone();
        if last.fragment().is_none() {
            last.set_fragment(requested.fragment());
        }
        last
    } else {
        requested.clone()
    }
}

/// The stylesheets the cascade sees, in the document order of the links
/// that name them (Z row S6, CH2.E20): the fetched sheet of each link in
/// `links`, with the link that owns it, skipping links whose sheet has not
/// landed or was not a sheet. A URL two links name is one fetch and two
/// sheets, as in Chromium.
pub(crate) fn sheets_in_link_order<T: Clone>(
    links: &[SheetLink],
    fetched: &std::collections::HashMap<Url, Option<T>>,
) -> Vec<(NodeId, T)> {
    links
        .iter()
        .filter_map(|link| fetched.get(&link.url).and_then(Option::clone).map(|sheet| (link.owner, sheet)))
        .collect()
}

/// SHEET-ADD-SCOPED-RESTYLE B: whether `sheet` can change no element's
/// style at `viewport` (the one a build's `@media` filter uses): each of its
/// rules is an `@font-face` outside any `@layer`, or sits under an `@media`
/// that does not apply there. Anything else counts as styling: a style
/// rule, any other at-rule, `@keyframes` (an animation may name it) and
/// `@layer` statements (they rank every sheet's layers). A link's own
/// `media` list only narrows where its rules apply, so the sheet's rules
/// alone decide.
pub(crate) fn sheet_styles_nothing(sheet: &Stylesheet, viewport: Option<(f32, f32)>) -> bool {
    sheet.keyframes.is_empty()
        && sheet.layer_statements.is_empty()
        && sheet.rules.iter().all(|rule| {
            let font_face = rule.layer.is_none() && rule.selector.trim().eq_ignore_ascii_case("@font-face");
            let applies = rule.media.is_empty() || viewport.is_some_and(|(w, h)| rule.applies_at(w, h));
            font_face || !applies
        })
}

/// Apply a link's serialized media list as the outermost condition on
/// its rules, layer statements and keyframes. An empty list applies everywhere.
pub(crate) fn sheet_under_media(sheet: &Stylesheet, media: &str) -> Stylesheet {
    let mut sheet = sheet.clone();
    if media.is_empty() {
        return sheet;
    }
    for rule in &mut sheet.rules {
        rule.media.insert(0, media.to_string());
    }
    for statement in &mut sheet.layer_statements {
        statement.media.insert(0, media.to_string());
    }
    for frames in &mut sheet.keyframes {
        frames.media.insert(0, media.to_string());
    }
    sheet
}

/// The view's external sheets from its links and fetched sheets: each
/// link's owner and its sheet, in document order.
pub(crate) fn link_sheets(
    links: &[SheetLink],
    fetched: &std::collections::HashMap<Url, Option<Stylesheet>>,
) -> (Vec<NodeId>, Vec<Stylesheet>) {
    sheets_in_link_order(links, fetched).into_iter().unzip()
}

/// The cascade order of a document's `<style>` and `<link>` sheets: one
/// tree walk, each sheet at its owner's position (CSSOM §6.1: the document
/// style sheets in tree order; #984 second HOLD), and for each `<link>`
/// sheet the serialized `media` list its element carries now (`""` for a
/// `<style>` sheet or no list). `inline` is the parsed `<style>` sheets
/// with their elements, in tree order; `owners` the link that owns each
/// external sheet. Only ad-hoc sheets without an owner follow the walk.
/// A known owner missing from the walk has left the document. Appending
/// its sheet here would give a removed sheet the highest source order.
pub(crate) fn sheet_document_order(
    document: &Document,
    inline: &[(NodeId, Rc<Stylesheet>)],
    external_count: usize,
    owners: &[NodeId],
    javascript_enabled: bool,
) -> Vec<(SheetRef, String)> {
    let mut order = Vec::with_capacity(inline.len() + external_count);
    let mut next_inline = 0;
    document.traverse(|node| {
        let Some(tag) = node.tag_name() else { return };
        if tag.eq_ignore_ascii_case("style") {
            if inline.get(next_inline).is_some_and(|(owner, _)| *owner == node.id) {
                order.push((SheetRef::Inline(next_inline), String::new()));
                next_inline += 1;
            }
        } else if tag.eq_ignore_ascii_case("link") {
            if let Some(i) = owners.iter().position(|owner| *owner == node.id) {
                if i < external_count
                    && stylesheet_href(node).is_some()
                    && sheet_element_counts(javascript_enabled, node)
                    && !document.sheet_waits_for_parser(node.id)
                    && !document.link_sheet_needs_refresh(node)
                    && !document.style_sheet_disabled(node)
                {
                    let media = node
                        .get_attribute("media")
                        .map(rustkit_css::media_query_list_serialize)
                        .unwrap_or_default();
                    order.push((SheetRef::External(i), media));
                }
            }
        }
    });
    order.extend((next_inline..inline.len()).map(|i| (SheetRef::Inline(i), String::new())));
    order.extend((owners.len()..external_count).map(|i| (SheetRef::External(i), String::new())));
    order
}

/// A frame paints in its own viewport. Resolve its fixed and sticky runs
/// here, before the containing page applies its independent window scroll.
pub(crate) fn append_scrolled<'a>(
    scrolled: &mut Vec<rustkit_layout::DisplayCommand>,
    commands: impl Iterator<Item = &'a rustkit_layout::DisplayCommand>,
    scroll_offset: (f32, f32),
) {
    use rustkit_layout::DisplayCommand;
    let translate = |x: f32, y: f32| DisplayCommand::PushTransform {
        matrix: [1.0, 0.0, 0.0, 1.0, x, y],
        origin: (0.0, 0.0),
    };
    // What the open sticky runs have moved things by, innermost last.
    let mut sticky: Vec<(f32, f32)> = Vec::new();
    scrolled.push(translate(-scroll_offset.0, -scroll_offset.1));
    scrolled.extend(commands.map(|command| match command {
        DisplayCommand::PushViewportFixed => {
            let around = *sticky.last().unwrap_or(&(0.0, 0.0));
            sticky.push((0.0, 0.0));
            translate(scroll_offset.0 - around.0, scroll_offset.1 - around.1)
        }
        DisplayCommand::PopViewportFixed => {
            sticky.pop();
            DisplayCommand::PopTransform
        }
        DisplayCommand::PushWindowSticky(rule) => {
            let around = *sticky.last().unwrap_or(&(0.0, 0.0));
            let (x, y) = rule.shift(scroll_offset, around);
            sticky.push((around.0 + x, around.1 + y));
            translate(x, y)
        }
        DisplayCommand::PopWindowSticky => {
            sticky.pop();
            DisplayCommand::PopTransform
        }
        other => other.clone(),
    }));
    scrolled.push(DisplayCommand::PopTransform);
}

/// Reference for drawing a window via the renderer's scroll offset.
#[cfg(test)]
pub(crate) fn scrolled_commands(
    commands: &[rustkit_layout::DisplayCommand],
    scroll_offset: (f32, f32),
) -> Vec<rustkit_layout::DisplayCommand> {
    let mut scrolled = Vec::with_capacity(commands.len() + 2);
    append_scrolled(&mut scrolled, commands.iter(), scroll_offset);
    scrolled
}

/// The page-space affine this box's own `transform` contributes, or `None`
/// when it has none.
///
/// This MIRRORS the painter (`DisplayCommand::PushTransform` in
/// rustkit-layout): the same `to_matrix(border_box.width, border_box.height)`
/// and the same origin resolution. The exported visual rect and the painted
/// pixels must not be able to disagree — if this drifts from the painter, the
/// oracle starts scoring a box the renderer never drew.
///
/// A transform applies about its origin, so the page-space affine is
/// `T(origin) · M · T(-origin)`.
pub(crate) fn own_transform_affine(layout_box: &LayoutBox) -> Option<[f32; 6]> {
    let transform = layout_box.style.effective_transform();
    if transform.is_identity() {
        return None;
    }
    let border_box = layout_box.dimensions.border_box();
    let m = transform.to_matrix(border_box.width, border_box.height);
    let ox = border_box.x
        + layout_box
            .style
            .transform_origin
            .x
            .to_px(16.0, rustkit_css::root_font_px(), border_box.width);
    let oy = border_box.y
        + layout_box
            .style
            .transform_origin
            .y
            .to_px(16.0, rustkit_css::root_font_px(), border_box.height);
    let to_origin = [1.0, 0.0, 0.0, 1.0, -ox, -oy];
    let from_origin = [1.0, 0.0, 0.0, 1.0, ox, oy];
    Some(compose_affine(from_origin, compose_affine(m, to_origin)))
}

/// Axis-aligned bounding box of a rect under an affine — what
/// `getBoundingClientRect()` returns, which is the geometry oracle's baseline.
pub(crate) fn transformed_bounds(m: [f32; 6], x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
    let map = |px: f32, py: f32| (m[0] * px + m[2] * py + m[4], m[1] * px + m[3] * py + m[5]);
    let corners = [map(x, y), map(x + w, y), map(x, y + h), map(x + w, y + h)];
    let min_x = corners.iter().map(|c| c.0).fold(f32::INFINITY, f32::min);
    let max_x = corners.iter().map(|c| c.0).fold(f32::NEG_INFINITY, f32::max);
    let min_y = corners.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
    let max_y = corners.iter().map(|c| c.1).fold(f32::NEG_INFINITY, f32::max);
    (min_x, min_y, max_x - min_x, max_y - min_y)
}

/// How far down the viewport can scroll: the bottom of the root box, or of
/// the lowest box under it if that is lower. Content that overflows a box of
/// fixed height (a `height: 100%` body), an absolutely positioned box, a
/// float and a relatively shifted box all extend the page, as in Chrome.
///
/// Not counted: a fixed box and what it holds (it does not move with the
/// page), and what is inside a box that clips or scrolls its own overflow.
/// `body` is such a box only when `html` keeps a non-visible overflow for
/// itself (`html_clips`); otherwise body's overflow belongs to the viewport.
/// Transforms are not applied.
pub(crate) fn scrollable_bottom(root: &LayoutBox, html_clips: bool) -> f32 {
    fn clips(b: &LayoutBox) -> bool {
        b.style.overflow_x != rustkit_css::Overflow::Visible
            || b.style.overflow_y != rustkit_css::Overflow::Visible
    }
    fn walk(b: &LayoutBox, descend: bool, bottom: &mut f32) {
        if b.style.position == rustkit_css::Position::Fixed {
            return;
        }
        let bb = b.dimensions.border_box();
        let edge = bb.y + bb.height;
        if edge.is_finite() {
            *bottom = bottom.max(edge);
        }
        if descend {
            for child in &b.children {
                walk(child, !clips(child), bottom);
            }
        }
    }
    let mut bottom = root.dimensions.margin_box().height;
    for body in &root.children {
        walk(body, !(html_clips && clips(body)), &mut bottom);
    }
    bottom
}

/// Hand script the geometry of `layout` without measuring it: the snapshot
/// is built on the first read (`DomBindings::set_geometry_source`). The
/// source holds the layout weakly, so it never keeps an old tree alive or
/// makes `Rc::make_mut` copy one; a layout replaced or patched in place
/// is republished before script runs again.
///
/// `root_element` is the document element's raw NodeId. It has no box of its
/// own: the layout's anonymous root stands in for it, and reports as it.
/// `lay` is the view's: its `boxless_styles` are read when the snapshot is
/// built, so the read sees this view's map however many views built since.
pub(crate) fn publish_geometry(
    bindings: &DomBindings,
    layout: &Rc<LayoutBox>,
    root_element: Option<usize>,
    lay: Rc<layout_ctx::ViewLayout>,
) {
    bindings.share_element_scrolls(lay.element_scrolls.clone());
    publish_animations(bindings, &lay);
    // LAT7: whether a write inside a hidden subtree can show it through a
    // `:has()` rule. The rule index a build left, live (a forced layout
    // rebuilds it); unknown counts as yes.
    let reads = Rc::downgrade(&lay);
    bindings.set_has_rules_probe(Some(Rc::new(move || {
        reads.upgrade().is_none_or(|lay| {
            lay.rule_reads
                .try_borrow()
                .ok()
                .and_then(|index| index.as_ref().map(|ix| ix.reads.invalidation.has))
                .unwrap_or(true)
        })
    })));
    // CNN-REPLAY-30S: whether a rule of the document's sheets can read attribute `name` (lowercased):
    // a selector names it, or a value uses `attr()`. The same live index; unknown counts as yes.
    let reads = Rc::downgrade(&lay);
    bindings.set_attr_rules_probe(Some(Rc::new(move |name: &str| {
        reads.upgrade().is_none_or(|lay| {
            lay.attr_reads.borrow().as_ref().as_ref().is_none_or(|names| names.iter().any(|n| n == name))
                || lay
                    .rule_reads
                    .try_borrow()
                    .ok()
                    .and_then(|index| index.as_ref().map(|ix| ix.reads.invalidation.attributes.contains_key(name)))
                    .unwrap_or(true)
        })
    })));
    // TREE-REUSE step (2), STYLE-PAINT-CHECK: whether an inline style write can change which
    // rules match (a `style` attribute test that flips, in the document's sheets or a shadow
    // tree's that sees the node, or a `:has()`). The same live index; unknown counts as yes.
    let reads = Rc::downgrade(&lay);
    bindings.set_style_attr_rules_probe(Some(Rc::new(move |node, old, new| {
        reads.upgrade().is_none_or(|lay| {
            lay.rule_reads
                .try_borrow()
                .ok()
                .and_then(|index| {
                    index.as_ref().map(|ix| {
                        let rules = &ix.reads.invalidation;
                        rules.has
                            || rules.style_write_rematches(old, new)
                            || crate::shadow_tree::shadow_sheets_read_style_attribute(node)
                    })
                })
                .unwrap_or(true)
        })
    })));
    // C2X-ROOT-CLASS-PAINT: whether a class change can switch only paint. The same live index;
    // unknown counts as no (the bindings also refuse a document with shadow trees).
    let reads = Rc::downgrade(&lay);
    bindings.set_paint_classes_probe(Some(Rc::new(move |class: &str| {
        reads.upgrade().is_some_and(|lay| {
            lay.rule_reads
                .try_borrow()
                .ok()
                .and_then(|index| index.as_ref().map(|ix| ix.reads.invalidation.paint_only_class(class)))
                .unwrap_or(false)
        })
    })));
    // IDLE-RELAYOUT F3: whether `customElements.define` can change which rules match: a
    // `:defined` in the document's sheets (the live index) or in a shadow tree's. Unknown is yes.
    let reads = Rc::downgrade(&lay);
    bindings.set_defined_rules_probe(Some(Rc::new(move |document| {
        let Some(lay) = reads.upgrade() else {
            return true;
        };
        let in_index = lay.rule_reads.try_borrow().ok().and_then(|index| index.as_ref().map(|ix| ix.reads.invalidation.defined));
        in_index.is_none_or(|defined| defined) || shadow_tree::any_tree_names_defined(document)
    })));
    // STYLE-PAINT-CHECK: what a custom property write on a node reads, from the uses of the
    // document's sheets (noted with the same index) and what can reach the node's subtree.
    let reads = Rc::downgrade(&lay);
    bindings.set_custom_property_uses_probe(Some(Rc::new(move |node, name| {
        let lay = reads.upgrade()?;
        let index = lay.rule_reads.try_borrow().ok()?;
        let ix = index.as_ref()?;
        style_paint_check::custom_property_reads(node, name, &ix.reads.invalidation.var_uses)
    })));
    // REBUILD-AUDIT-READS: whether the sheets of the last build, a style-only one included,
    // have an `@container` rule (a style read then lays out). Live; unknown counts as yes.
    let reads = Rc::downgrade(&lay);
    bindings.set_container_rules_probe(Some(Rc::new(move || {
        reads.upgrade().is_none_or(|lay| lay.container_rules.get())
    })));
    let offset_size = body_offset_size(layout);
    let layout = Rc::downgrade(layout);
    let hit_layout = layout.clone();
    bindings.set_hit_tester(Some(layout_hit_tester(move || hit_layout.upgrade(), lay.element_scrolls.clone())));
    let text_layout = layout.clone();
    bindings.set_text_rects(Some(layout_text_rects(move || text_layout.upgrade())));
    let styles_layout = layout.clone();
    let styles = computed_lines_source(move || styles_layout.upgrade(), root_element, lay.clone());
    let hidden_styles = lay.hidden_styles.clone();
    bindings.set_geometry_source_with_size(Box::new(move || {
        let Some(layout) = layout.upgrade() else {
            return Default::default();
        };
        let _snapshot_time = time_stage(Stage::Snapshot);
        let started = std::time::Instant::now();
        set_root_font_for(&layout, root_element, &lay);
        let snapshot = geometry_only(&layout, root_element);
        debug!(
            elements = snapshot.0.len(),
            ms = started.elapsed().as_secs_f64() * 1000.0,
            "Geometry snapshot built on first read"
        );
        snapshot
    }), offset_size);
    // LAT8: each element's computed style is formatted on its first read.
    bindings.set_computed_lines(Some(styles));
    // YAHOO-Y1: a read of an unstyled hidden element asks the next build to style it.
    bindings.set_hidden_styles(Some(hidden_styles));
}

/// The CSS animations as of this frame, for `getAnimations()`, and the
/// properties they animate, for computed reads.
pub(crate) fn publish_animations(bindings: &DomBindings, lay: &layout_ctx::ViewLayout) {
    {
        let anims = lay.animations.borrow();
        let mut animated = lay.animated.borrow_mut();
        animated.css = anims.describe();
        animated.css_props = anims.animated_props();
    }
    bindings.share_animated_styles(lay.animated.clone());
}

/// ROOT-REM: make the view's `rem` (its `<html>` font-size at its last build) the thread's.
pub(crate) fn install_view_root_font(lay: &layout_ctx::ViewLayout) {
    rustkit_css::set_root_font_px(lay.root_font_px.get().unwrap_or(16.0));
}

/// The root element's font size for `rem`, as `geometry_with_root` sets it.
pub(crate) fn set_root_font_for(layout: &LayoutBox, root_element: Option<usize>, lay: &layout_ctx::ViewLayout) {
    let boxless = lay.boxless_styles.borrow();
    let root_style = root_element
        .and_then(|n| boxless.get(&n))
        .map(|b| &*b.box_.style)
        .unwrap_or(&*layout.style);
    computed_read::set_root_font(root_style);
    install_view_root_font(lay);
}

/// An `<input>`'s `size` attribute as a number of characters (HTML
/// §4.10.5.3.2, the rules for parsing non-negative integers): leading ASCII
/// whitespace, an optional "+", then the digits up to the first other
/// character ("10px" is 10, "3.9" is 3, "1e2" is 1); 20 unless that is 1 to
/// 2147483647. `HTMLInputElement.size` reads it the same way (dom.rs).
pub(crate) fn input_size_attribute(value: Option<&str>) -> u32 {
    let text = value.unwrap_or("").trim_start_matches(['\t', '\n', '\u{c}', '\r', ' ']);
    let text = text.strip_prefix('+').unwrap_or(text);
    let digits: &str = &text[..text.bytes().take_while(u8::is_ascii_digit).count()];
    match digits.trim_start_matches('0').len() {
        0 if digits.is_empty() => 20,
        n if n > 10 => 20,
        _ => digits.parse::<u64>().ok().filter(|n| (1..=2_147_483_647).contains(n)).map_or(20, |n| n as u32),
    }
}

/// How long after a step of a gesture the next step still belongs to it. A
/// flick's events, inertia included, come much closer together than this.
/// Which wheels are steps of a gesture is the platform's to say (macOS
/// marks them with a phase; `PendingScroll::gesture`).
pub(crate) const WHEEL_GESTURE_HOLD: std::time::Duration = std::time::Duration::from_millis(300);

/// CH2.E7: a thumb drag in progress. The scroll follows the pointer's
/// travel along the bar from where the press was.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarDrag {
    pub(crate) target: WheelTarget,
    pub(crate) vertical: bool,
    pub(crate) start_pointer: f32,
    pub(crate) start_scroll: (f32, f32),
    pub(crate) scroll_per_px: f32,
}

/// What a point on a styled scrollbar is over.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ScrollbarSpot {
    Thumb(rustkit_layout::scroll::BarGeometry),
    /// The track before (-1) or after (+1) the thumb.
    Track(rustkit_layout::scroll::BarGeometry, f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum WheelTarget {
    Window,
    Element(usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WheelGesture {
    pub(crate) target: WheelTarget,
    pub(crate) last: std::time::Instant,
    /// What rounding the last step to a whole pixel left over.
    pub(crate) rest: (f32, f32),
    /// Whether that wheel was a step of a gesture (`Engine::wheel_at`).
    pub(crate) gesture: bool,
}

/// Copy the view's element scroll offsets onto the scrollers of a layout tree,
/// clamping each to what its box can scroll now. Costs nothing on a page where
/// script scrolled no element.
pub(crate) fn stamp_element_scrolls(root: &LayoutBox, scrolls: &rustkit_bindings::SharedElementScrolls) {
    fn walk(b: &LayoutBox, offsets: &mut HashMap<usize, (f32, f32)>) {
        if b.is_element_scroller() {
            if let Some(offset) = b.node_id.and_then(|node| offsets.get_mut(&node)) {
                let (max_x, max_y) = b.element_scroll_max();
                offset.0 = offset.0.min(max_x).max(0.0);
                offset.1 = offset.1.min(max_y).max(0.0);
                b.element_scroll.set(*offset);
            }
        }
        for child in &b.children {
            walk(child, offsets);
        }
    }
    let mut scrolls = scrolls.borrow_mut();
    if !scrolls.offsets.is_empty() {
        walk(root, &mut scrolls.offsets);
    }
}

/// `Range.getClientRects` over the tree `layout` gives: where the
/// characters of a text node are (`LayoutBox::text_range_rects`).
pub(crate) fn layout_text_rects(layout: impl Fn() -> Option<Rc<LayoutBox>> + 'static) -> rustkit_bindings::TextRects {
    // Where each text node's runs are in the tree last asked about, found
    // in one walk (R1 MED 2: a range asks about every text node in it, and
    // each ask walked the whole tree). Held weakly: while it is, the tree
    // at that address is not changed in place (`Rc::make_mut` moves it).
    type Indexed = (std::rc::Weak<LayoutBox>, rustkit_layout::selection::TextRunIndex);
    let indexed: std::cell::RefCell<Option<Indexed>> = std::cell::RefCell::new(None);
    std::rc::Rc::new(move |node, span, collapsed| {
        let Some(layout) = layout() else { return Vec::new() };
        let mut indexed = indexed.borrow_mut();
        if !indexed.as_ref().is_some_and(|(of, _)| std::ptr::eq(of.as_ptr(), Rc::as_ptr(&layout))) {
            *indexed = Some((Rc::downgrade(&layout), layout.text_run_index()));
        }
        let index = &indexed.as_ref().expect("just set").1;
        layout
            .text_range_rects_in(index, node, span, collapsed)
            .into_iter()
            .map(|r| [r.x, r.y, r.width, r.height])
            .collect()
    })
}

/// `elementFromPoint` over the tree `layout` gives, with the offsets script
/// has written by then: it answers before the engine's next paint.
pub(crate) fn layout_hit_tester(
    layout: impl Fn() -> Option<Rc<LayoutBox>> + 'static,
    scrolls: rustkit_bindings::SharedElementScrolls,
) -> rustkit_bindings::HitTester {
    let stamped = Cell::new(0u64);
    std::rc::Rc::new(move |x, y, scroll| {
        let layout = layout()?;
        let generation = scrolls.borrow().generation;
        if stamped.get() != generation {
            stamp_element_scrolls(&layout, &scrolls);
            stamped.set(generation);
        }
        layout.stamp_sticky_shifts(scroll);
        let hit = layout.hit_test_scrolled(x, y, scroll);
        // No box under the point: the bindings answer the root element.
        hit.as_ref().and_then(|hit| hit.node_id)
    })
}

#[cfg(test)]
/// `geometry_snapshot`, with the document element reported as the root box
/// and the styles of `boxless` elements (`ViewLayout::boxless_styles`:
/// display: contents or none, dropped empty boxes, the root) added. A node
/// that also produced a box keeps that box's style. `pseudos`
/// (`ViewLayout::pseudo_styles`) join their element's lines, each row's
/// name prefixed `::before ` or `::after `. `svg_paint`
/// (`ViewLayout::svg_paint`) adds every inline svg element's `fill` and
/// `stroke` rows, as `computed_lines_source` reads them (A2.1).
pub(crate) fn geometry_with_root(
    layout: &LayoutBox,
    root_element: Option<usize>,
    boxless: &HashMap<usize, layout_ctx::BoxlessStyle>,
    pseudos: &HashMap<(usize, &'static str), ComputedStyle>,
    svg_paint: Option<&svg_computed::SvgPaintSnapshot>,
    svg_inline_display: &std::collections::HashSet<usize>,
) -> (HashMap<usize, rustkit_bindings::BoxGeometry>, HashMap<usize, String>) {
    // `rem` is the root element's font size. The root element has no box of
    // its own here; its style is with the boxless ones.
    let root_style = root_element
        .and_then(|n| boxless.get(&n))
        .map(|b| &*b.box_.style)
        .unwrap_or(&*layout.style);
    computed_read::set_root_font(root_style);
    let mut snapshot = geometry_snapshot(layout);
    if let Some(root) = root_element {
        snapshot.0.entry(root).or_insert_with(|| root_element_geometry(layout));
    }
    // An inline svg the build made `inline-block` reads `inline` (`ViewLayout::svg_inline_display`).
    for node in svg_inline_display {
        if let Some(lines) = snapshot.1.get_mut(node) {
            *lines = lines.replacen("display\tinline-block", "display\tinline", 1);
        }
    }
    for (node, style) in boxless {
        snapshot.1.entry(*node).or_insert_with(|| {
            let mut lines = boxless_style_lines(style);
            if style.own_vars {
                lines.push_str(&custom_property_lines(&style.box_.style.custom_properties));
            }
            lines
        });
    }
    for ((node, pseudo), style) in pseudos {
        if let Some(lines) = snapshot.1.get_mut(node) {
            for row in pseudo_style_lines(style).lines() {
                lines.push_str(&format!("\n{pseudo} {row}"));
            }
            // Its own custom properties (`note_pseudo_style` empties an
            // inherited set), the whole set, as an element publishes it.
            for row in custom_property_lines(&style.custom_properties).lines().skip(2) {
                lines.push_str(&format!("\n{pseudo} {row}"));
            }
        }
    }
    // A2.1: svg content's fill / stroke, its `currentcolor` the `<svg>`
    // box's `color` (the box `computed_lines_source` indexes). Content
    // with no box and no boxless style has these rows alone.
    if let Some(svg_paint) = svg_paint {
        let index = style_box_index(layout);
        let color_of = |svg: usize| -> Option<rustkit_css::Color> {
            let (path, _) = index.get(&svg)?;
            let mut b: &LayoutBox = layout;
            for i in path {
                b = b.children.get(*i as usize)?;
            }
            Some(b.style.color)
        };
        for (node, (fill, stroke)) in svg_paint.every_fill_stroke(&color_of) {
            snapshot
                .1
                .entry(node)
                .or_default()
                .push_str(&format!("\nfill\t{fill}\nstroke\t{stroke}"));
        }
    }
    snapshot
}

/// `computed_style_lines` for a pseudo-element's cascaded style. No box's
/// used values are read: `width`/`height` are the declared lengths, and the
/// rest of the box model reads 0.
pub(crate) fn pseudo_style_lines(style: &ComputedStyle) -> String {
    let declared = |l: &rustkit_css::Length| match l {
        rustkit_css::Length::Px(p) => css_px(*p),
        _ => "auto".to_string(),
    };
    let (width, height) = (declared(&style.width), declared(&style.height));
    computed_style_lines(&LayoutBox::new(BoxType::Inline, style.clone()))
        .lines()
        .filter_map(|row| match row.split_once('\t') {
            Some(("width", _)) => Some(format!("width\t{width}")),
            Some(("height", _)) => Some(format!("height\t{height}")),
            // Shorthands, logical names and the origin would be read off the
            // box that was never laid out: leave them unsaid, and a transform
            // with a percentage too. The physical margin and padding rows
            // were already published this way.
            Some((name, _))
                if ["margin", "padding", "inset", "transform-origin"]
                    .iter()
                    .any(|p| name.starts_with(p))
                    && !["-top", "-right", "-bottom", "-left"].iter().any(|e| name.ends_with(e)) =>
            {
                None
            }
            Some(("transform", _)) if format!("{:?}", style.transform).contains("Percent") => {
                Some("transform\t".to_string())
            }
            _ => Some(row.to_string()),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl layout_ctx::LayoutCtx {
    /// Remember `box_`'s computed style for an element the box tree will
    /// not keep (`display: contents` or `none`, a dropped empty box, the
    /// root), in the map of the view being built
    /// (`ViewLayout::boxless_styles`), so `getComputedStyle` reads the
    /// style and not `none`. `parent` is the parent element's style, for
    /// the custom-property rows (`None` publishes the set). A later real
    /// box for the same node wins in `geometry_with_root`. An ad-hoc build
    /// with no view has no script to read it, and notes nothing.
    pub(crate) fn note_boxless_style(&self, box_: &LayoutBox, parent: Option<&ComputedStyle>) {
        self.note_boxless_style_as(box_, parent, false, false);
    }

    /// `note_boxless_style`, marking the note as a hidden subtree's
    /// (`BoxlessStyle::hidden`) when `hidden`.
    pub(crate) fn note_boxless_style_as(&self, box_: &LayoutBox, parent: Option<&ComputedStyle>, hidden: bool, svg: bool) {
        let Some(node) = box_.node_id else {
            return;
        };
        self.with_building_lay(|lay| {
            let own_vars = parent.is_none_or(|p| {
                !Arc::ptr_eq(&p.custom_properties, &box_.style.custom_properties)
            });
            let mut noted = LayoutBox::new(BoxType::Block, box_.style.clone());
            noted.node_id = Some(node);
            lay.boxless_styles
                .borrow_mut()
                .insert(node, layout_ctx::BoxlessStyle { box_: noted, own_vars, hidden, svg });
            if hidden {
                lay.hidden_styles.held.set(true);
            }
        });
    }

    /// `<head>`'s computed style (`display: none` whatever is declared:
    /// it never generates a box here) and its subtree's, for script
    /// (YAHOO-Y1). `root_ancestor` is `<html>`'s chain entry.
    pub(crate) fn note_head_styles(
        &self,
        head: &Rc<Node>,
        stylesheets: &[Stylesheet],
        css_vars: &HashMap<String, String>,
        root_ancestor: &[Ancestor],
        html_style: &ComputedStyle,
    ) {
        match self.with_building_lay(|lay| lay.hidden_styles.walked.get()) {
            None => return,
            Some(false) => {
                self.forget_hidden_notes(head);
                return;
            }
            Some(true) => {}
        }
        let NodeType::Element { tag_name, attributes, .. } = &head.node_type else {
            return;
        };
        let _relational = RelationalNodeScope::enter(Some(head.clone()));
        let siblings = head.parent().map(|p| {
            p.children().iter().filter(|c| matches!(c.node_type, NodeType::Element { .. })).count()
        });
        let sib = SiblingContext {
            index: 0,
            count: siblings.unwrap_or(1).max(1),
            type_index: 0,
            type_count: 1,
            has_children: Engine::node_has_children(head),
        };
        let mut style = self.compute_style_for_element(
            tag_name,
            attributes,
            stylesheets,
            css_vars,
            root_ancestor,
            &[],
            sib,
            Some(html_style),
        );
        self.resolve_computed_values(&mut style, Some(html_style));
        style.display = rustkit_css::Display::None;
        let mut styled = LayoutBox::new(BoxType::Block, style);
        styled.node_id = Some(head.id.raw());
        self.note_boxless_style(&styled, Some(html_style));
        self.note_hidden_subtree_styles(
            head,
            "head",
            attributes,
            stylesheets,
            css_vars,
            root_ancestor,
            &styled.style,
            false,
        );
    }

    /// Drop the hidden-subtree notes (`BoxlessStyle::hidden`) of every
    /// element under `node`.
    pub(crate) fn forget_hidden_notes(&self, node: &Rc<Node>) {
        self.with_building_lay(|lay| {
            let mut notes = lay.boxless_styles.borrow_mut();
            if !notes.values().any(|n| n.hidden) {
                return;
            }
            let mut stack: Vec<Rc<Node>> = node.children().iter().cloned().collect();
            while let Some(n) = stack.pop() {
                if notes.get(&n.id.raw()).is_some_and(|b| b.hidden) {
                    notes.remove(&n.id.raw());
                }
                stack.extend(n.children().iter().cloned());
            }
            lay.hidden_styles.held.set(notes.values().any(|n| n.hidden));
        });
    }

    /// YAHOO-Y1: style the element children of `node`, an element that
    /// generates no box (`display: none`, `<head>`), and everything under
    /// them, for `getComputedStyle` alone. Chrome reads each such element's
    /// own computed value (an abspos `inline-block` in `<head>` reads
    /// `block`); with nothing styled they read `none`, and ad-block bait
    /// checks took that for an ad blocker. Cascade and computed values
    /// only: no boxes, no transitions, no memo, no restyle bookkeeping.
    /// `ancestors` are `node`'s, `style` is its computed style. A build
    /// with no view (nothing can read the notes) walks nothing.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn note_hidden_subtree_styles(
        &self,
        node: &Rc<Node>,
        tag_lower: &str,
        attributes: &rustkit_dom::AttrMap,
        stylesheets: &[Stylesheet],
        css_vars: &HashMap<String, String>,
        ancestors: &[Ancestor],
        style: &ComputedStyle,
        svg: bool,
    ) {
        // An svg's content is walked when its svg was asked for (`ViewLayout::svg_walked`, which
        // the caller checks), whatever the hidden walk does.
        let walk = match self.with_building_lay(|lay| lay.hidden_styles.walked.get()) {
            None => return,
            Some(walk) => walk || svg,
        };
        if !walk {
            // A restyle keeps the notes it does not walk: under an
            // element it built, they may be stale. Forgotten, a read
            // misses and asks for the walk again.
            if RESTYLE_BUILD.with(|b| b.borrow().is_some()) {
                self.forget_hidden_notes(node);
            }
            return;
        }
        let children: Vec<Rc<Node>> = node
            .children()
            .iter()
            .filter(|c| matches!(c.node_type, NodeType::Element { .. }))
            .cloned()
            .collect();
        if children.is_empty() {
            return;
        }
        let carried = match document_rule_index(stylesheets) {
            Some(ix) => ix.reads.ancestor_entry_attributes(attributes),
            None => attributes.clone(),
        };
        let mut chain: Vec<Ancestor> = Vec::with_capacity(ancestors.len() + 1);
        chain.push(Rc::new((
            tag_lower.to_string(),
            element_classes(attributes),
            attributes.get("id").cloned(),
            Some(Rc::new(carried)),
        )));
        chain.extend(ancestors.iter().cloned());
        let mut type_totals: HashMap<String, usize> = HashMap::new();
        for c in &children {
            if let NodeType::Element { tag_name, .. } = &c.node_type {
                *type_totals.entry(lower_tag(tag_name).into_owned()).or_insert(0) += 1;
            }
        }
        let mut type_seen: HashMap<String, usize> = HashMap::new();
        let mut preceding: Vec<SiblingKey> = Vec::with_capacity(children.len());
        for child in &children {
            let NodeType::Element { tag_name, attributes, .. } = &child.node_type else {
                continue;
            };
            let t = lower_tag(tag_name).into_owned();
            let live = self.live_attributes(child, &t, attributes);
            // Metadata elements read `display: none` from the no-style
            // fallback, as in Chrome; a site's `<head>` holds hundreds, and
            // styling them would cost every build. They still count as
            // siblings for `:nth-child()`.
            if matches!(
                &*t,
                "script" | "style" | "meta" | "link" | "title" | "base" | "template" | "noscript"
            ) {
                *type_seen.entry(t.clone()).or_insert(0) += 1;
                let state = ElementState::of(&t, &live);
                preceding.push((t, element_classes(&live), attributes.get("id").cloned(), state));
                continue;
            }
            let sib = SiblingContext {
                index: preceding.len(),
                count: children.len(),
                type_index: type_seen.get(&t).copied().unwrap_or(0),
                type_count: type_totals.get(&t).copied().unwrap_or(1),
                has_children: Engine::node_has_children(child),
            };
            let mut child_style = {
                let _relational = RelationalNodeScope::enter(Some(child.clone()));
                let _own = shadow_tree::OwnRules::install(child, &t, &live, &chain, sib);
                self.compute_style_for_element(
                    tag_name,
                    &live,
                    stylesheets,
                    css_vars,
                    &chain,
                    &preceding,
                    sib,
                    Some(style),
                )
            };
            self.resolve_computed_values(&mut child_style, Some(style));
            // The build's blockification (CSS Display 3 §2.7), for the
            // value script reads; `none` and `contents` stay.
            let out_of_flow = matches!(
                child_style.position,
                rustkit_css::Position::Absolute | rustkit_css::Position::Fixed
            );
            if out_of_flow {
                child_style.float = rustkit_css::Float::None;
            }
            let is_item = style.display.is_flex() || style.display.is_grid();
            if is_item || out_of_flow || child_style.float != rustkit_css::Float::None {
                child_style.display = child_style.display.blockified();
            }
            let mut noted = LayoutBox::new(BoxType::Block, child_style);
            noted.node_id = Some(child.id.raw());
            self.note_boxless_style_as(&noted, Some(style), true, svg);
            self.note_hidden_subtree_styles(
                child,
                &t,
                &live,
                stylesheets,
                css_vars,
                &chain,
                &noted.style,
                svg,
            );
            *type_seen.entry(t.clone()).or_insert(0) += 1;
            let state = ElementState::of(&t, &live);
            preceding.push((t, element_classes(&live), attributes.get("id").cloned(), state));
        }
    }

    /// Remember the cascaded `::before`/`::after` style of `node` for
    /// `getComputedStyle(el, pseudo)`, in the map of the view being built. A
    /// `display: none` pseudo has no box to read it from, and that is the
    /// usual shape of the breakpoint idiom. `None` drops what a restyle left.
    /// A pseudo that declares no `--*` of its own is noted with an empty
    /// custom-property set: script reads its element's (inherited) set then,
    /// and only a pseudo with its own publishes rows for it.
    pub(crate) fn note_pseudo_style(
        &self,
        node: usize,
        pseudo: &'static str,
        style: Option<&ComputedStyle>,
        element: &ComputedStyle,
    ) {
        self.with_building_lay(|lay| {
            let mut styles = lay.pseudo_styles.borrow_mut();
            match style {
                Some(style) => {
                    let mut noted = style.clone();
                    if Arc::ptr_eq(&noted.custom_properties, &element.custom_properties) {
                        noted.custom_properties = Default::default();
                    }
                    styles.insert((node, pseudo), noted);
                }
                None if !styles.is_empty() => {
                    styles.remove(&(node, pseudo));
                }
                None => {}
            }
        });
    }
}

#[cfg(test)]
/// Where the layout put every element, by DOM node, for script geometry reads
/// (`DomBindings::set_geometry`). An element laid out as several boxes (a
/// block split around anonymous boxes) reports the union of its boxes.
/// `scroll_*` is the extent of the box's descendants from its padding edge.
/// Neither transforms nor element scrolls are applied: each box names the
/// nearest scroller or transformed box that moves it, and a read goes up the
/// chain, so a scroll does not cost a new snapshot.
pub(crate) fn geometry_snapshot(
    root: &LayoutBox,
) -> (HashMap<usize, rustkit_bindings::BoxGeometry>, HashMap<usize, String>) {
    geometry_snapshot_with(root, true)
}

/// `geometry_snapshot`, with each element's computed-style rows only when
/// `with_styles` (LAT8: script's reads format them per element instead,
/// `computed_lines_source`).
pub(crate) fn geometry_snapshot_with(
    root: &LayoutBox,
    with_styles: bool,
) -> (HashMap<usize, rustkit_bindings::BoxGeometry>, HashMap<usize, String>) {
    /// `parent_vars` is the custom-property set of the nearest element
    /// ancestor's box (anonymous boxes between do not count): an element
    /// whose set is another `Arc` publishes it with its style rows.
    ///
    /// `scrollers` is the nearest scroller or transformed box moving each kind
    /// of box under this one. An absolute box is in the scrolling box of its
    /// containing block, and a fixed box in none, unless a transform holds it.
    #[derive(Clone, Copy)]
    struct Scrollers {
        flow: Option<usize>,
        absolute: Option<usize>,
        fixed: Option<usize>,
        /// Under a fixed box the scroll does not move, and under a containing
        /// block for fixed boxes, which holds one to the page: a transform,
        /// a filter, `will-change` or `contain`. Chromium's others
        /// (`perspective`, `backdrop-filter`, `transform-style`,
        /// `content-visibility`) are not read here.
        held: bool,
        holds_fixed: bool,
    }
    fn walk(
        b: &LayoutBox,
        out: &mut HashMap<usize, rustkit_bindings::BoxGeometry>,
        mut styles: Option<&mut HashMap<usize, String>>,
        parent_vars: Option<&Arc<rustkit_css::CustomProperties>>,
        scrollers: Scrollers,
    ) -> Option<(f32, f32, f32, f32)> {
        // The bounding rect (left, top, right, bottom) of this box and everything under it.
        let bb = b.dimensions.border_box();
        let (bx, by, bw, bh) = (
            finite_f32(bb.x),
            finite_f32(bb.y),
            finite_f32(bb.width),
            finite_f32(bb.height),
        );
        let scroller = match b.position {
            Position::Absolute => scrollers.absolute,
            Position::Fixed => scrollers.fixed,
            _ => scrollers.flow,
        };
        let scrolls = b.is_element_scroller();
        let sticky = b.sticky_rule.get();
        // A transform does not apply to a plain inline box, as in Chrome.
        let transform = match b.box_type {
            BoxType::Inline => None,
            _ if b.node_id.is_none() => None,
            _ => own_transform_affine(b),
        };
        let transformed = transform.is_some();
        let inner = if scrolls || transformed || sticky.is_some() { b.node_id } else { scroller };
        let positioned = b.position != Position::Static || b.style.position != rustkit_css::Position::Static;
        let held = scrollers.held || (b.position == Position::Fixed && !scrollers.holds_fixed);
        let holds_fixed = transformed || b.holds_fixed_boxes();
        let under = Scrollers {
            flow: inner,
            absolute: if positioned || holds_fixed { inner } else { scrollers.absolute },
            fixed: if holds_fixed { inner } else { scrollers.fixed },
            held,
            holds_fixed: scrollers.holds_fixed || holds_fixed,
        };
        // What the children reach, without this box's own border: that is
        // not scrollable overflow.
        let mut content: Option<(f32, f32, f32, f32)> = None;
        let own_vars = b.node_id.is_some()
            && parent_vars.is_none_or(|p| !Arc::ptr_eq(p, &b.style.custom_properties));
        let child_vars = if b.node_id.is_some() { Some(&b.style.custom_properties) } else { parent_vars };
        for child in &b.children {
            if let Some(c) = walk(child, out, styles.as_deref_mut(), child_vars, under) {
                content = Some(match content {
                    Some(e) => (e.0.min(c.0), e.1.min(c.1), e.2.max(c.2), e.3.max(c.3)),
                    None => c,
                });
            }
        }
        let extent = Some(if b.clips_its_content() {
            let (mut right, mut bottom) = (bx + bw, by + bh);
            b.reach_as_overflow(&mut right, &mut bottom);
            (bx, by, right, bottom)
        } else {
            match content {
                Some(c) => (bx.min(c.0), by.min(c.1), (bx + bw).max(c.2), (by + bh).max(c.3)),
                None => (bx, by, bx + bw, by + bh),
            }
        });
        if let Some(node) = b.node_id {
            let pb = b.dimensions.padding_box();
            let (px, py, pw, ph) = (
                finite_f32(pb.x),
                finite_f32(pb.y),
                finite_f32(pb.width),
                finite_f32(pb.height),
            );
            let (right, bottom) = if scrolls {
                let (x, y) = b.element_scroll_max();
                (px + pw + x, py + ph + y)
            } else {
                content.map_or((px + pw, py + ph), |e| (e.2, e.3))
            };
            // The computed value, not the layout box's: a relative or sticky
            // box is laid out as static, but it is still positioned (it is
            // an offsetParent).
            let position = match b.style.position {
                rustkit_css::Position::Static => 0,
                rustkit_css::Position::Fixed => 2,
                _ => 1,
            };
            let geometry = rustkit_bindings::BoxGeometry {
                x: finite_f32(bb.x),
                y: finite_f32(bb.y),
                width: finite_f32(bb.width),
                height: finite_f32(bb.height),
                border_left: finite_f32(b.dimensions.border.left),
                border_top: finite_f32(b.dimensions.border.top),
                client_width: pw,
                client_height: ph,
                scroll_width: finite_f32((right - px).max(pw)),
                scroll_height: finite_f32((bottom - py).max(ph)),
                position,
                scroller,
                transform,
                scrolls,
                sticky,
                held,
            };
            if let Some(styles) = styles {
                styles.entry(node).or_insert_with(|| {
                    let mut lines = computed_style_lines(b);
                    if own_vars {
                        lines.push_str(&custom_property_lines(&b.style.custom_properties));
                    }
                    lines
                });
            }
            out.entry(node)
                .and_modify(|g| {
                    // A second box of the same element: union.
                    let (l, t) = (g.x.min(geometry.x), g.y.min(geometry.y));
                    let (r, bt) = (
                        (g.x + g.width).max(geometry.x + geometry.width),
                        (g.y + g.height).max(geometry.y + geometry.height),
                    );
                    g.x = l;
                    g.y = t;
                    g.width = r - l;
                    g.height = bt - t;
                    g.scroll_width = g.scroll_width.max(geometry.scroll_width);
                    g.scroll_height = g.scroll_height.max(geometry.scroll_height);
                })
                .or_insert(geometry);
        }
        extent
    }
    let mut out = HashMap::new();
    let mut styles = HashMap::new();
    let none = Scrollers { flow: None, absolute: None, fixed: None, held: false, holds_fixed: false };
    walk(root, &mut out, with_styles.then_some(&mut styles), None, none);
    (out, styles)
}

/// Where each element's computed style comes from in a layout, as
/// `geometry_snapshot` picks it: the first of its boxes finished in a
/// post-order walk (the path of child indices to it), and whether that box
/// publishes its own custom-property set.
pub(crate) fn style_box_index(root: &LayoutBox) -> HashMap<usize, (Vec<u32>, bool)> {
    fn walk(
        b: &LayoutBox,
        path: &mut Vec<u32>,
        parent_vars: Option<&Arc<rustkit_css::CustomProperties>>,
        out: &mut HashMap<usize, (Vec<u32>, bool)>,
    ) {
        let own_vars = b.node_id.is_some()
            && parent_vars.is_none_or(|p| !Arc::ptr_eq(p, &b.style.custom_properties));
        let child_vars = if b.node_id.is_some() { Some(&b.style.custom_properties) } else { parent_vars };
        for (i, child) in b.children.iter().enumerate() {
            path.push(i as u32);
            walk(child, path, child_vars, out);
            path.pop();
        }
        if let Some(node) = b.node_id {
            out.entry(node).or_insert_with(|| (path.clone(), own_vars));
        }
    }
    let mut out = HashMap::new();
    walk(root, &mut Vec::new(), None, &mut out);
    out
}

/// SVG-CHILD-STYLE-READ-NO-BUILD: answer a forced style read that asked only for inline svgs'
/// content (`HiddenStyles::svg_wanted`, from `style_hidden_if_unstyled`) with a restyle build of
/// those svgs: their content's notes go into `lay.boxless_styles` as a full build would leave
/// them, and the computed lines are the current layout's. `None` (and the svgs still wanted)
/// when the read must take the full style build instead: a write, a control value or another
/// hidden subtree waits for it, no current layout is at hand, or an svg is not in a plan.
#[allow(clippy::too_many_arguments)]
pub(crate) fn svg_content_restyle(
    lctx: &layout_ctx::LayoutCtx,
    lay: &Rc<layout_ctx::ViewLayout>,
    document: &Rc<Document>,
    building: &layout_ctx::BuildView,
    current_layout: impl FnOnce() -> Option<Rc<LayoutBox>>,
    writes: &rustkit_bindings::ControlWrites,
    sheets: &Rc<Vec<Stylesheet>>,
    javascript_enabled: bool,
) -> Option<rustkit_bindings::ForcedGeometry> {
    if writes.probe.cause != "hidden_style"
        || writes.probe.layout_write_pending
        || !writes.values.is_empty()
        || !writes.checked.is_empty()
        || lay.hidden_styles.wanted.get()
    {
        return None;
    }
    let svgs: Vec<usize> = lay.hidden_styles.svg_wanted.borrow().clone();
    if svgs.is_empty() {
        return None;
    }
    let layout = current_layout()?;
    let RestylePlan { roots, path, pending } = restyle_plan(document, &svgs).ok()?;
    let started = std::time::Instant::now();
    let baseline = AnimationBaseline::save(lay);
    let memo_aside = StyleMemoAside::take();
    RESTYLE_BUILD.with(|build| {
        *build.borrow_mut() = Some(RestyleBuild {
            path,
            roots: roots.iter().copied().collect(),
            pending,
            found: HashMap::new(),
            dropped: Default::default(),
            refused: None,
            walked: 0,
            reached: Default::default(),
        })
    });
    // Taken whether the build returns or unwinds: a later build must not run as this restyle.
    struct TakeRestyle;
    impl Drop for TakeRestyle {
        fn drop(&mut self) {
            RESTYLE_BUILD.with(|build| build.borrow_mut().take());
        }
    }
    let take = TakeRestyle;
    let _tree = lctx.style_document(building.for_build(), document, sheets, javascript_enabled);
    let build = RESTYLE_BUILD.with(|build| build.borrow_mut().take());
    drop(take);
    drop(memo_aside);
    baseline.restore(lay);
    // #1855 R2: as the other restyle caller does, a build that refused or missed a root styled
    // nothing for it. `style_document` took the svgs off `svg_wanted` at its start, so they go
    // back on it, and the read takes the full style build.
    let missed = match &build {
        None => Some("no restyle build"),
        Some(build) if build.refused.is_some() => build.refused,
        Some(build) if roots.iter().any(|root| !build.reached.contains(root)) => Some("an svg the build did not reach"),
        Some(_) => None,
    };
    if let Some(why) = missed {
        let mut wanted = lay.hidden_styles.svg_wanted.borrow_mut();
        for svg in &svgs {
            if !wanted.contains(svg) {
                wanted.push(*svg);
            }
        }
        drop(wanted);
        debug!(svgs = svgs.len(), why, "Forced style of svg content: restyle missed, full style build");
        return None;
    }
    debug!(
        svgs = svgs.len(),
        ms = started.elapsed().as_secs_f64() * 1000.0,
        "Forced style of svg content (restyle of its svg)"
    );
    let root_element = document.document_element().map(|e| e.id.raw());
    Some(rustkit_bindings::ForcedGeometry {
        offset_size: None,
        source: Box::new(|| (HashMap::new(), HashMap::new())),
        text_rects: None,
        hit_tester: None,
        computed_lines: Some(computed_lines_source(move || Some(layout.clone()), root_element, lay.clone())),
        max_scroll: (0.0, 0.0),
        framed: false,
    })
}

/// LAT8: formats one element's computed style of `layout` on its first
/// read, the rows `geometry_with_root` built for every element: the box's
/// (or, without a box, the element's boxless style), its own custom
/// properties, then its pseudo-elements'. The index of boxes is built on
/// the first read; `layout` gives the layout while it is current.
pub(crate) fn computed_lines_source(
    layout: impl Fn() -> Option<Rc<LayoutBox>> + 'static,
    root_element: Option<usize>,
    lay: Rc<layout_ctx::ViewLayout>,
) -> rustkit_bindings::ComputedLines {
    let index: std::cell::OnceCell<HashMap<usize, (Vec<u32>, bool)>> = std::cell::OnceCell::new();
    Rc::new(move |node| {
        let layout = layout()?;
        let _snapshot_time = time_stage(Stage::Snapshot);
        let boxless = lay.boxless_styles.borrow();
        let root_style = root_element
            .and_then(|n| boxless.get(&n))
            .map(|b| &*b.box_.style)
            .unwrap_or(&*layout.style);
        computed_read::set_root_font(root_style);
        // The rows read `rustkit_css::root_font_px` too, on a read that lays nothing out.
        install_view_root_font(&lay);
        let index = index.get_or_init(|| style_box_index(&layout));
        let box_at = |node: usize| -> Option<&LayoutBox> {
            let (path, _) = index.get(&node)?;
            let mut b: &LayoutBox = &layout;
            for i in path {
                b = b.children.get(*i as usize)?;
            }
            Some(b)
        };
        // A2.1: svg content's computed fill / stroke (`svg_computed`).
        let svg_rows = || -> Option<String> {
            let snapshot = lay.svg_paint.borrow().clone()?;
            let (fill, stroke) = snapshot.fill_stroke(node, &|svg| box_at(svg).map(|b| b.style.color))?;
            Some(format!("\nfill\t{fill}\nstroke\t{stroke}"))
        };
        let mut lines = match index.get(&node) {
            Some((path, own_vars)) => {
                let mut b: &LayoutBox = &layout;
                for i in path {
                    b = b.children.get(*i as usize)?;
                }
                let mut lines = computed_style_lines(b);
                if lay.svg_inline_display.borrow().contains(&node) {
                    lines = lines.replacen("display\tinline-block", "display\tinline", 1);
                }
                if *own_vars {
                    lines.push_str(&custom_property_lines(&b.style.custom_properties));
                }
                lines
            }
            None => match boxless.get(&node) {
                Some(style) => {
                    if style.svg {
                        lay.svg_style_reads.set(lay.svg_style_reads.get().saturating_add(1));
                    } else if style.hidden {
                        lay.hidden_style_reads.set(lay.hidden_style_reads.get().saturating_add(1));
                    }
                    let mut lines = boxless_style_lines(style);
                    if style.own_vars {
                        lines.push_str(&custom_property_lines(&style.box_.style.custom_properties));
                    }
                    lines
                }
                // svg content has no box and no style: its paint rows alone.
                None => return svg_rows(),
            },
        };
        if let Some(rows) = svg_rows() {
            lines.push_str(&rows);
        }
        for ((at, pseudo), style) in lay.pseudo_styles.borrow().iter() {
            if *at != node {
                continue;
            }
            for row in pseudo_style_lines(style).lines() {
                lines.push_str(&format!("\n{pseudo} {row}"));
            }
            for row in custom_property_lines(&style.custom_properties).lines().skip(2) {
                lines.push_str(&format!("\n{pseudo} {row}"));
            }
        }
        Some(lines)
    })
}

/// The document build attaches body directly under the viewport. A block
/// body has one border box, unlike an inline split across several fragments.
/// Its offset size is independent of transforms, sticky shifts and scroll.
pub(crate) fn body_offset_size(layout: &LayoutBox) -> Option<(usize, f32, f32)> {
    let [body] = layout.children.as_slice() else { return None };
    if !matches!(body.box_type, BoxType::Block) || body.identity.as_ref()?.tag != "body" {
        return None;
    }
    let bb = body.dimensions.border_box();
    Some((body.node_id?, finite_f32(bb.width), finite_f32(bb.height)))
}

/// The geometry of every element of `layout`, with the root element's
/// (LAT8: the styles are `computed_lines_source`'s).
pub(crate) fn geometry_only(
    layout: &LayoutBox,
    root_element: Option<usize>,
) -> (HashMap<usize, rustkit_bindings::BoxGeometry>, HashMap<usize, String>) {
    let mut snapshot = geometry_snapshot_with(layout, false);
    if let Some(root) = root_element {
        snapshot.0.entry(root).or_insert_with(|| root_element_geometry(layout));
    }
    snapshot
}

/// The custom properties in effect on an element, as rows after its
/// `computed_style_lines`: a `custom\t` marker (the set is published here,
/// even when empty) then one `custom\t--name\tvalue` row each. An element
/// publishes its set only when it is not its parent's (the `Arc` is
/// shared down the tree until an element declares a `--*`), so a read of
/// `getPropertyValue('--x')` walks up to the nearest publishing ancestor
/// (`computedMap` in rustkit-bindings). A newline or tab in a value would
/// split the row, and becomes a space.
pub(crate) fn custom_property_lines(vars: &rustkit_css::CustomProperties) -> String {
    let mut out = String::from("\ncustom\t");
    for (name, value) in vars.to_map() {
        out.push_str("\ncustom\t");
        out.push_str(&name);
        out.push('\t');
        out.extend(value.chars().map(|c| if c == '\n' || c == '\t' || c == '\r' { ' ' } else { c }));
    }
    out
}

/// The view's document element, by raw NodeId.
pub(crate) fn root_element_id(view: &ViewState) -> Option<usize> {
    Some(view.document.as_ref()?.document_element()?.id.raw())
}

/// The document element's geometry, from the anonymous root box that lays
/// out in its place. Until 2026-10-22 the root element had none: its
/// `getBoundingClientRect()` was an empty rectangle at the viewport origin
/// however far the window was scrolled, and its `offsetHeight` was 0. Code
/// that finds an element's place in the document as its top less the root
/// element's (react-virtualized's `WindowScroller`, many lazy loaders)
/// measured it short by the scroll offset, so a feed that mounted after the
/// user scrolled rendered the rows of the wrong place and the viewport stayed
/// white (yahoo.com after two flicks).
pub(crate) fn root_element_geometry(root: &LayoutBox) -> rustkit_bindings::BoxGeometry {
    let bb = root.dimensions.border_box();
    let pb = root.dimensions.padding_box();
    // The root box is stretched to the viewport so the canvas background
    // fills the window; html is not. With `height: auto` it is as tall as
    // what it holds (body's margin box), shorter than the viewport on a
    // short page. Only an explicit html height keeps the box's own.
    let content_bottom = root
        .children
        .iter()
        .map(|c| {
            let m = c.dimensions.margin_box();
            m.y + m.height
        })
        .fold(bb.y, f32::max);
    // An explicit html height is the rect's height, resolved against the
    // initial containing block; body's margin box overflows it rather than
    // growing it, and the root box itself is stretched to the viewport, so
    // neither can stand in for it (CH2.B8: `html, body { height: 100% }`
    // with body's 8px margin read 216, Chromium 200; `html { height: 50px }`
    // read the viewport's 200).
    let (vw, vh) = root.viewport;
    let edges = root.dimensions.padding.vertical() + root.dimensions.border.vertical();
    let height = match &root.root_element_height {
        None | Some(rustkit_css::Length::Auto) | Some(rustkit_css::Length::FitContent) => {
            content_bottom - bb.y
        }
        Some(l) => l.to_px_with_viewport(16.0, rustkit_css::root_font_px(), vh, vw, vh).max(0.0) + edges,
    };
    let bottom = content_bottom;
    rustkit_bindings::BoxGeometry {
        x: bb.x,
        y: bb.y,
        width: bb.width,
        height,
        border_left: root.dimensions.border.left,
        border_top: root.dimensions.border.top,
        client_width: pb.width,
        client_height: pb.height,
        scroll_width: pb.width,
        scroll_height: (bottom - pb.y).max(pb.height),
        position: 0,
        scroller: None,
        transform: None,
        scrolls: false,
        sticky: None,
        held: false,
    }
}

/// A CSS keyword from a `Debug` variant name: `InlineBlock` -> `inline-block`.
pub(crate) fn css_keyword(debug: &str) -> String {
    let mut out = String::new();
    for (i, c) in debug.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out.replace("no-wrap", "nowrap")
}

/// `rgb()` / `rgba()` the way `getComputedStyle` serialises a colour.
pub(crate) fn css_color(c: rustkit_css::Color) -> String {
    if c.a >= 1.0 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, c.a)
    }
}

pub(crate) fn finite_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

pub(crate) fn css_px(v: f32) -> String {
    let v = finite_f32(v);
    let r = (v * 100.0).round() / 100.0;
    if r.fract() == 0.0 { format!("{}px", r as i64) } else { format!("{r}px") }
}

/// One corner's used radii as `<n>px` strings. A percentage resolves against
/// the border box: width for the horizontal radius, height for the vertical.
pub(crate) fn corner_radii_px(
    c: &rustkit_css::CornerRadius,
    font_px: f32,
    width: f32,
    height: f32,
) -> (String, String) {
    (
        radius_computed(&c.horizontal, font_px, width),
        radius_computed(&c.vertical, font_px, height),
    )
}

/// One radius as its computed value (css-backgrounds-3 §5.1, Chrome 148):
/// a percentage stays one, a `calc()` mix of a percentage and lengths is
/// `calc(P% + Npx)` (em / rem folded to px), any other length is px.
/// `min()` / `max()` / `clamp()` and viewport units still resolve against
/// `size`, as before (computed reads have no viewport).
pub(crate) fn radius_computed(length: &rustkit_css::Length, font_px: f32, size: f32) -> String {
    use rustkit_css::Length;
    let resolved = || css_px(length.to_px(font_px, rustkit_css::root_font_px(), finite_f32(size)).max(0.0));
    match length {
        Length::Percent(p) => format!("{}%", finite_f32(p.max(0.0))),
        Length::Calc(sum) if sum.vw == 0.0 && sum.vh == 0.0 && sum.vmin == 0.0 && sum.vmax == 0.0 => {
            let px = sum.px + sum.em * font_px + sum.rem * computed_read::root_font();
            match (sum.percent, px) {
                (p, _) if p == 0.0 => css_px(px.max(0.0)),
                (p, px) if px == 0.0 => format!("{}%", finite_f32(p)),
                (p, px) if px < 0.0 => format!("calc({}% - {})", finite_f32(p), css_px(-px)),
                (p, px) => format!("calc({}% + {})", finite_f32(p), css_px(px)),
            }
        }
        _ => resolved(),
    }
}

pub(crate) fn corner_longhand(horizontal: &str, vertical: &str) -> String {
    if horizontal == vertical {
        horizontal.to_string()
    } else {
        format!("{horizontal} {vertical}")
    }
}

/// The `border-radius` shorthand the way Chrome serialises a computed value:
/// four horizontal radii, then ` / ` and the vertical radii when any corner
/// is elliptical. Each side drops a value the 1–4 expansion would refill,
/// so an unset radius is `0px` rather than four zeros.
pub(crate) fn border_radius_shorthand(corners: &[(String, String); 4]) -> String {
    fn minimize(v: [&str; 4]) -> String {
        if v[0] == v[1] && v[1] == v[2] && v[2] == v[3] {
            v[0].to_string()
        } else if v[0] == v[2] && v[1] == v[3] {
            format!("{} {}", v[0], v[1])
        } else if v[1] == v[3] {
            format!("{} {} {}", v[0], v[1], v[2])
        } else {
            format!("{} {} {} {}", v[0], v[1], v[2], v[3])
        }
    }
    let horizontal = minimize([
        &corners[0].0,
        &corners[1].0,
        &corners[2].0,
        &corners[3].0,
    ]);
    if corners.iter().all(|(h, v)| h == v) {
        horizontal
    } else {
        format!(
            "{horizontal} / {}",
            minimize([&corners[0].1, &corners[1].1, &corners[2].1, &corners[3].1])
        )
    }
}

thread_local! {
    /// How many elements' computed-style rows this thread formatted for
    /// script reads (LAT8), never reset.
    pub(crate) static STYLE_ROWS_FORMATTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// LAT8's counters on this thread: element style rows formatted for the
/// snapshot, and the snapshot stage's ms.
#[cfg(test)]
pub(crate) fn snapshot_counters() -> (u64, f64) {
    (STYLE_ROWS_FORMATTED.with(|c| c.get()), relayout_cause::snapshot_total_ms())
}

/// `computed_style_lines` for a boxless note (`ViewLayout::boxless_styles`). An element that is
/// not rendered (`display: none` or `contents`, or in a hidden subtree, YAHOO-Y1) has no used
/// box model, so its margins and paddings read their computed values (CSSOM §9, resolved value:
/// the used value only "if the property applies to the element and the element is rendered"),
/// as Chrome does, not the zero box the note carries; so do its border widths, width and
/// height. REPLAY-DRAW-MEM: wordpress sums its hidden logo items'
/// `margin-inline-end` to size a marquee and appended copies until the sum passed the bar,
/// forever when every margin read 0px. Geometry (offset, client sizes, the bounding rect) is
/// not here: it stays 0. The root and a dropped empty box are rendered and keep their used
/// values. The shorthands and flow-relative names (`margin-inline-end`) follow the computed
/// sides, as a laid-out box's follow its used ones (`computed_read::edge_rows`), placed by the
/// element's writing mode and direction (`ComputedStyle::logical_flow`). A value
/// `computed_read::length` cannot write (a viewport unit: the cascade leaves `2vw` unresolved
/// and no viewport is at hand here) keeps the zero box's row.
pub(crate) fn boxless_style_lines(note: &layout_ctx::BoxlessStyle) -> String {
    let lines = computed_style_lines(&note.box_);
    let s = &*note.box_.style;
    let none = s.display == rustkit_css::Display::None;
    let contents = s.display == rustkit_css::Display::Contents;
    if !(note.hidden || none || contents) {
        return lines;
    }
    let font_px = match s.font_size {
        rustkit_css::Length::Px(p) => p,
        _ => 16.0,
    };
    let value = |l: &rustkit_css::Length| computed_read::length(l, font_px);
    let mut rows: Vec<(String, String)> = Vec::new();
    for (edge, sides) in [
        ("margin", [&s.margin_top, &s.margin_right, &s.margin_bottom, &s.margin_left]),
        ("padding", [&s.padding_top, &s.padding_right, &s.padding_bottom, &s.padding_left]),
    ] {
        let names = ["top", "right", "bottom", "left"].map(|side| format!("{edge}-{side}"));
        let values = sides.map(|l| value(l));
        for (name, v) in names.iter().zip(&values) {
            if let Some(v) = v {
                rows.push((name.clone(), v.clone()));
            }
        }
        // The shorthand and the flow-relative names, as a laid-out box publishes them
        // (`computed_read::rows`), when all four sides could be written and not all are 0px.
        if let [Some(t), Some(r), Some(b), Some(l)] = &values {
            if [t, r, b, l].iter().any(|v| v.as_str() != "0px") {
                rows.extend(computed_read::edge_rows(edge, s.logical_flow, t, r, b, l));
            }
        }
    }
    // Border widths: the cascade already zeroed a side with no style.
    let borders = [
        (&s.border_top_width, s.border_top_style),
        (&s.border_right_width, s.border_right_style),
        (&s.border_bottom_width, s.border_bottom_style),
        (&s.border_left_width, s.border_left_style),
    ]
    .map(|(w, style)| match style {
        rustkit_css::BorderStyle::None => Some("0px".to_string()),
        _ => value(w),
    });
    for (side, v) in ["top", "right", "bottom", "left"].iter().zip(&borders) {
        if let Some(v) = v {
            rows.push((format!("border-{side}-width"), v.clone()));
        }
    }
    if let [Some(t), Some(r), Some(b), Some(l)] = &borders {
        if [t, r, b, l].iter().any(|v| v.as_str() != "0px") {
            rows.push(("border-width".to_string(), computed_read::sides(t, r, b, l)));
        }
    }
    for (name, l) in [("width", &s.width), ("height", &s.height)] {
        if let Some(v) = value(l) {
            rows.push((name.to_string(), v));
        }
    }
    let mut out: Vec<String> = Vec::new();
    for row in lines.split('\n') {
        let name = row.split_once('\t').map_or(row, |(n, _)| n);
        if !rows.iter().any(|(n, _)| n == name) {
            out.push(row.to_string());
        }
    }
    out.extend(rows.into_iter().map(|(n, v)| format!("{n}\t{v}")));
    out.join("\n")
}

/// The computed style of one box as `name\tvalue` lines, for the properties
/// the engine models and script commonly reads. Sizes and box edges are the
/// used values from the laid-out box (what `getComputedStyle` reports for
/// `width`, `height`, `margin-*`, `padding-*`, `border-*-width`); `display`
/// is the engine's own set, so `li` reads `block`, not `list-item`.
pub(crate) fn computed_style_lines(b: &LayoutBox) -> String {
    STYLE_ROWS_FORMATTED.with(|c| c.set(c.get() + 1));
    let s = &*b.style;
    let d = &b.dimensions;
    // The border widths as CSS reports them. A styled scrollbar's space
    // is its own gutter (`Dimensions::scrollbar`), not border (CH2.E7).
    let css_border = d.border;
    let font_px = match s.font_size {
        rustkit_css::Length::Px(p) => p,
        _ => 16.0,
    };
    let offset = |l: &Option<rustkit_css::Length>, size: f32| match l {
        None | Some(rustkit_css::Length::Auto) => "auto".to_string(),
        Some(l) => css_px(l.to_px(font_px, rustkit_css::root_font_px(), size)),
    };
    let line_height = match s.line_height {
        rustkit_css::LineHeight::Normal => "normal".to_string(),
        rustkit_css::LineHeight::Number(n) => css_px(n * font_px),
        rustkit_css::LineHeight::Px(p) => css_px(p),
    };
    let letter_spacing = match &s.letter_spacing {
        rustkit_css::Length::Zero => "normal".to_string(),
        rustkit_css::Length::Px(p) if *p == 0.0 => "normal".to_string(),
        l => computed_read::length(l, font_px).unwrap_or_default(),
    };
    let box_edges = d.border_box();
    // `display: contents` has no used box. CSSOM returns the computed
    // value, which for `width`/`height: auto` is `auto`, not `0px`.
    let (width, height) = if s.display == rustkit_css::Display::Contents {
        ("auto".to_string(), "auto".to_string())
    } else {
        (css_px(d.content.width), css_px(d.content.height))
    };
    let radii = [
        corner_radii_px(&s.border_top_left_radius, font_px, box_edges.width, box_edges.height),
        corner_radii_px(&s.border_top_right_radius, font_px, box_edges.width, box_edges.height),
        corner_radii_px(&s.border_bottom_right_radius, font_px, box_edges.width, box_edges.height),
        corner_radii_px(&s.border_bottom_left_radius, font_px, box_edges.width, box_edges.height),
    ];
    let more = computed_read::rows(b, font_px, &line_height);
    let rows: Vec<(&str, String)> = vec![
        ("display", s.display_keyword().to_string()),
        ("position", css_keyword(&format!("{:?}", s.position))),
        ("float", css_keyword(&format!("{:?}", s.float))),
        ("visibility", css_keyword(&format!("{:?}", s.visibility))),
        ("pointer-events", css_keyword(&format!("{:?}", s.pointer_events))),
        ("opacity", format!("{}", s.opacity)),
        ("overflow-x", css_keyword(&format!("{:?}", s.overflow_x))),
        ("overflow-y", css_keyword(&format!("{:?}", s.overflow_y))),
        ("box-sizing", css_keyword(&format!("{:?}", s.box_sizing))),
        // `auto` and `0` are both 0 to layout; the declared flag tells them apart.
        ("z-index", if s.z_index_declared { s.z_index.to_string() } else { "auto".into() }),
        ("width", width),
        ("height", height),
        ("margin-top", css_px(d.margin.top)),
        ("margin-right", css_px(d.margin.right)),
        ("margin-bottom", css_px(d.margin.bottom)),
        ("margin-left", css_px(d.margin.left)),
        ("padding-top", css_px(d.padding.top)),
        ("padding-right", css_px(d.padding.right)),
        ("padding-bottom", css_px(d.padding.bottom)),
        ("padding-left", css_px(d.padding.left)),
        ("border-top-width", css_px(css_border.top)),
        ("border-right-width", css_px(css_border.right)),
        ("border-bottom-width", css_px(css_border.bottom)),
        ("border-left-width", css_px(css_border.left)),
        ("border-top-left-radius", corner_longhand(&radii[0].0, &radii[0].1)),
        ("border-top-right-radius", corner_longhand(&radii[1].0, &radii[1].1)),
        ("border-bottom-right-radius", corner_longhand(&radii[2].0, &radii[2].1)),
        ("border-bottom-left-radius", corner_longhand(&radii[3].0, &radii[3].1)),
        ("border-radius", border_radius_shorthand(&radii)),
        ("top", offset(&s.top, d.content.height)),
        ("right", offset(&s.right, d.content.width)),
        ("bottom", offset(&s.bottom, d.content.height)),
        ("left", offset(&s.left, d.content.width)),
        ("color", css_color(s.color)),
        ("background-color", css_color(s.background_color)),
        ("font-size", css_px(font_px)),
        ("font-weight", s.font_weight.0.to_string()),
        ("font-style", css_keyword(&format!("{:?}", s.font_style))),
        ("font-family", serialize_font_family_list(&s.font_family)),
        ("line-height", line_height),
        ("letter-spacing", letter_spacing),
        ("text-align", css_keyword(&format!("{:?}", s.text_align))),
        ("text-transform", css_keyword(&format!("{:?}", s.text_transform))),
        ("white-space", css_keyword(&format!("{:?}", s.white_space))),
        ("flex-direction", css_keyword(&format!("{:?}", s.flex_direction))),
        // A string in double quotes, `"` and `\` escaped; `normal` with no
        // string (Chrome 148 reads `none` on an element as `normal` too).
        // netflix's form picks its layout from it.
        ("content", match &s.content {
            Some(text) => css_string(text),
            None => "normal".to_string(),
        }),
    ];
    let mut lines = rows
        .into_iter()
        .chain(outline_rows(s, font_px))
        .map(|(n, v)| format!("{n}\t{v}"))
        .collect::<Vec<_>>()
        .join("\n");
    lines.push_str(&more);
    lines
}

/// The `getComputedStyle` rows of the outline family, as Chromium writes them.
pub(crate) fn outline_rows(s: &ComputedStyle, font_px: f32) -> [(&'static str, String); 5] {
    let color = css_color(s.outline.color.unwrap_or(s.color));
    let style = s.outline.style.keyword();
    let width = css_px(s.outline.used_width(font_px, 16.0));
    [
        ("outline", format!("{color} {style} {width}")),
        ("outline-color", color),
        ("outline-style", style.to_string()),
        ("outline-width", width),
        // In 64ths of a pixel: not rounded to two places as `css_px` does.
        ("outline-offset", format!("{}px", s.outline.used_offset(font_px, computed_read::root_font()))),
    ]
}

/// A CSS string serialised the way CSSOM does: double quotes, `"` and `\`
/// escaped, and a control character (a `\a` line break resolved by the
/// parser, say) as `\<hex> ` so the value stays on one row of the
/// tab-separated lines script reads.
pub(crate) fn css_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\0' => out.push('\u{FFFD}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Wrap a serialised layout tree with the provenance an oracle needs.
///
/// Split out of `export_layout_json` so it can be asserted on directly. The
/// two text fields are the provenance a capture carries so a gate can REFUSE,
/// not a feature flag: nothing in layout or paint reads them back.
///
/// `TextShaper::shape` has three bodies. The one compiled on any target that is
/// neither Windows nor macOS is a stub — it assigns `font_size * 0.5` to each
/// ASCII character, reads no font, and returns `Ok`. A capture taken on such a
/// build carries geometry measured against a fixed ruler while looking exactly
/// like a capture that shaped, and Gate A cannot tell the two apart from the
/// rects alone. For 57 nights it did not try, and the Linux trench seat's
/// boards were read as RustKit box-math deltas throughout
/// (trench/digest-parity-finish-line.md, 2026-10-01).
pub(crate) fn layout_export_wrapper(
    layout_json: serde_json::Value,
    width: u32,
    height: u32,
) -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "viewport": {
            "width": width,
            "height": height
        },
        "text_backend": rustkit_layout::TEXT_SHAPER_BACKEND,
        "text_metrics_font_derived": rustkit_layout::TEXT_METRICS_ARE_FONT_DERIVED,
        "root": layout_json
    })
}

/// Convert one layout box to its JSON form for `export_layout_json`.
///
/// Module-level rather than nested so it can be tested directly: the engine
/// tests that go through `build_layout_from_document` need a GPU compositor and
/// SKIP when none is present, which would make an identity test vacuous on any
/// machine without a GPU adapter.
/// One SVG shape element's geometry bbox, in the inline `<svg>` subtree's own
/// USER units, with the join key Chrome reports for it.
///
/// SVG shape elements generate NO CSS box, so they are absent from the layout
/// tree by design — but Chrome's baseline is `getBoundingClientRect()` over
/// `querySelectorAll('*')`, which reports a rect for every rendered shape. So
/// `shelf`'s `svg > circle` and `svg > path` reached Gate A as `missing_box`
/// join failures and could never be compared, which put a ceiling on the
/// metric that nobody chose: the case cannot reach geometry-green however
/// correct the engine is.
///
/// These are emitted as children of the svg's box under `"type": "svg_shape"`
/// — named so no reader mistakes them for CSS boxes — carrying the geometry
/// RustKit will actually paint, through the same viewBox transform
/// `SvgDocument::render_with_color` uses.
///
/// MEASURED against Chrome (run 37096150470, `macos-14`, and
/// `baselines/chrome-148/builtins/shelf/layout-rects.json`): the rect is the
/// FILL geometry bbox with STROKE EXCLUDED. `circle r=8` under
/// `stroke-width="2"` reports 9.333332px at scale 14/24, which is 16.0 user
/// units — the fill box (18 would be the stroke box).
#[derive(Debug, Clone)]
pub(crate) struct SvgShapeBox {
    pub(crate) tag: String,
    pub(crate) selector: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// The shapes of one inline `<svg>` subtree, keyed by its `inline_svg_key`.
pub(crate) struct InlineSvgShapes {
    pub(crate) view_box: Option<rustkit_svg::ViewBox>,
    pub(crate) stretch: bool,
    pub(crate) shapes: Vec<SvgShapeBox>,
}

/// Parse a `points` list (`"1,2 3,4"` / `"1 2 3 4"`) into coordinate pairs.
pub(crate) fn svg_points(raw: &str) -> Vec<(f32, f32)> {
    let nums: Vec<f32> = raw
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    nums.chunks_exact(2).map(|p| (p[0], p[1])).collect()
}

pub(crate) fn bounds_of_points(points: &[(f32, f32)]) -> Option<(f32, f32, f32, f32)> {
    let (first, rest) = points.split_first()?;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.0, first.1, first.0, first.1);
    for &(x, y) in rest {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Some((min_x, min_y, max_x - min_x, max_y - min_y))
}
