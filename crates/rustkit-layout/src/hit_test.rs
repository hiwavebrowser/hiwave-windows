use crate::{BoxType, DisplayList, LayoutBox, Position, Rect};
use rustkit_css::Float;

/// `LayoutBox::hit_overflow`. A note the hit test keeps beside the layout,
/// not part of it: two trees that lay out the same are the same tree
/// whether or not a point was ever asked of them, so it prints as nothing.
#[derive(Default)]
pub struct HitOverflowMark(std::cell::Cell<u8>);

/// A box's kept paint order (`LayoutBox::stack_order`), with the generation of its layout's root it was
/// made in (`StackGen`). A copy starts empty, as `HitOverflowMark` does. Printed as `_`, as
/// `HitOverflowMark` is: a layout's dump does not depend on whether a hit test or a paint ran.
#[derive(Default)]
pub struct StackOrderCache(pub(crate) std::cell::RefCell<Option<(u64, std::sync::Arc<StackOrder>)>>);

/// A layout root's generation for kept paint orders (`LayoutBox::stack_gen`). Generations are unique in
/// the process, so an order kept under another tree's or an older generation is never taken. A copy
/// starts at 0 (a new generation when first asked).
#[derive(Default)]
pub struct StackGen(std::cell::Cell<u64>);

impl Clone for StackGen {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for StackGen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("_")
    }
}

static NEXT_STACK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

std::thread_local! {
    /// The generation of the layout the hit test running on this thread reads (`HitGen`); 0 outside one.
    static HIT_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// While held, the hit test on this thread reads and keeps paint orders of generation `.0`.
struct HitGen(u64);

impl HitGen {
    fn enter(generation: u64) -> Self {
        HitGen(HIT_GEN.with(|g| g.replace(generation)))
    }
}

impl Drop for HitGen {
    fn drop(&mut self) {
        let previous = self.0;
        HIT_GEN.with(|g| g.set(previous));
    }
}

impl std::fmt::Debug for StackOrderCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("_")
    }
}

impl Clone for StackOrderCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// A copy starts with no mark: the engine copies a laid-out tree to move
/// boxes on it (an animation frame answered to a forced read), and a mark
/// made before the move would stop the hit test at a box something now
/// reaches out of.
impl Clone for HitOverflowMark {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl HitOverflowMark {
    pub(crate) fn get(&self) -> u8 {
        self.0.get()
    }

    pub(crate) fn set(&self, mark: u8) {
        self.0.set(mark);
    }
}

impl std::fmt::Debug for HitOverflowMark {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("_")
    }
}

/// What a box and the boxes under it reach, for `mark_hit_overflow`: one
/// rectangle each for the boxes its ancestors' clips apply to, the absolute
/// boxes still looking for their containing block, and the fixed ones.
struct HitReach {
    flow: Option<Rect>,
    absolute: Option<Rect>,
    fixed: Option<Rect>,
    /// Something here moves without a layout (a transform, a sticky box):
    /// where it reaches is not known from the layout alone.
    moves: bool,
}

fn union_reach(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            Some(Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y))
        }
        (a, b) => a.or(b),
    }
}

impl LayoutBox {
    /// The z-index this box paints at among its siblings when it is
    /// positioned (CSS 2.1 Appendix E steps 3 and 8), or `None` for a box
    /// that paints in normal flow.
    ///
    /// The engine transfers `position: relative` as `Position::Static`
    /// (its geometry path is not ready), so
    /// `self.position` alone put a relative box in normal flow, under an
    /// earlier absolute sibling and with its `z-index` ignored: railway.com's
    /// `relative z-10` hero text painted under its `absolute inset-0` image
    /// (hand test 10-27, R2). Read the computed style for those. A text run
    /// copies its parent's style and an anonymous box is not an element, so
    /// only element boxes count. `sticky` is laid out as static too, and
    /// paints over what it sticks above.
    pub fn paint_z(&self) -> Option<i32> {
        if self.position != Position::Static {
            return Some(self.z_index);
        }
        let element = !matches!(
            self.box_type,
            BoxType::Text(_) | BoxType::AnonymousBlock | BoxType::LineBreak
        );
        let offset = matches!(self.style.position, rustkit_css::Position::Relative | rustkit_css::Position::Sticky);
        (element && offset).then_some(self.style.z_index)
    }

    /// The z-index `child` paints at among this box's children when it
    /// paints positioned (CSS 2.1 Appendix E steps 3 and 8), or `None` when
    /// it paints in normal flow. Asks `child.paint_z()` first (positioned and
    /// `relative` boxes), then the flex/grid item rule below.
    ///
    /// A flex or grid item whose `z-index` is not `auto` paints as if it
    /// were `position: relative`, even when it is static (CSS Flexbox §4.3,
    /// CSS Grid §9.5). netflix.com's hero text and email form are a
    /// `static; z-index: 3` flex item after an absolute poster-collage
    /// layer; in normal flow they painted under it (hand test 10-27, N1b).
    /// The engine keeps `z-index: auto` as 0, so an item with an explicit
    /// `z-index: 0` stays in normal flow here. Only element boxes count: a
    /// text run copies its parent's style and an anonymous box is no item.
    pub fn child_paint_z(&self, child: &LayoutBox) -> Option<i32> {
        if let Some(z) = child.paint_z() {
            return Some(z);
        }
        let item = matches!(
            self.style.display,
            rustkit_css::Display::Flex
                | rustkit_css::Display::InlineFlex
                | rustkit_css::Display::Grid
                | rustkit_css::Display::InlineGrid
        ) && !matches!(
            child.box_type,
            BoxType::Text(_) | BoxType::AnonymousBlock | BoxType::LineBreak
        );
        (item && child.style.z_index != 0).then_some(child.style.z_index)
    }

    /// Get children sorted by z-index for painting.
    pub fn get_paint_order(&self) -> Vec<&LayoutBox> {
        let mut normal_flow: Vec<&LayoutBox> = Vec::new();
        let mut positioned: Vec<(&LayoutBox, i32)> = Vec::new();

        for child in &self.children {
            match self.child_paint_z(child) {
                None => normal_flow.push(child),
                Some(z) => positioned.push((child, z)),
            }
        }

        // Sort positioned elements by z-index
        positioned.sort_by_key(|a| a.1);

        // Combine: negative z-index, normal flow, positive z-index
        let mut result: Vec<&LayoutBox> = Vec::new();

        // Add negative z-index positioned elements first
        for (child, z) in positioned.iter() {
            if *z < 0 {
                result.push(child);
            }
        }

        // Add normal flow elements
        result.extend(normal_flow);

        // Add zero and positive z-index positioned elements
        for (child, z) in positioned.iter() {
            if *z >= 0 {
                result.push(child);
            }
        }

        result
    }

    /// Perform hit testing at the given point.
    /// Returns the hit test result with information about the element at the point.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<HitTestResult> {
        let _generation = self.ensure_hit_overflow();
        self.hit_test_internal(x, y, (0.0, 0.0), 0, false, (false, false, false))
    }

    /// Hit test a point of the window (VIEWPORT coordinates) in a page
    /// scrolled by `scroll`, when `self` is the root of the layout.
    ///
    /// The page's boxes are in document coordinates and move with the
    /// scroll. A `position: fixed` box does not (the painter's
    /// `PushViewportFixed` run), so it is tested with the viewport point,
    /// wherever it sits in the tree: it is not inside its parent's box. A
    /// fixed box with a negative `z-index` is under the page; the others
    /// are over it, the highest `z-index` and then the latest first.
    pub fn hit_test_scrolled(&self, viewport_x: f32, viewport_y: f32, scroll: (f32, f32)) -> Option<HitTestResult> {
        let _generation = self.ensure_hit_overflow();
        let mut held = Vec::new();
        self.hit_test_held_fixed(viewport_x, viewport_y, 0, &mut held);
        self.top_held_or_page(held, viewport_x, viewport_y, scroll)
    }

    /// `hit_test_scrolled` with the fixed boxes already found
    /// (`held_fixed_paths` of this same layout). Finding them visits every
    /// box, and every pointer move is a hit test: with the paths in hand a
    /// hit test is those boxes and the pruned walk of the page.
    pub fn hit_test_scrolled_with(
        &self,
        viewport_x: f32,
        viewport_y: f32,
        scroll: (f32, f32),
        held_fixed: &[Vec<usize>],
    ) -> Option<HitTestResult> {
        let _generation = self.ensure_hit_overflow();
        let mut held = Vec::new();
        for path in held_fixed {
            let mut ancestors = Vec::with_capacity(path.len());
            let mut at = self;
            for &index in path {
                let Some(child) = at.children.get(index) else {
                    // Not this layout's paths: find the boxes again.
                    return self.hit_test_scrolled(viewport_x, viewport_y, scroll);
                };
                ancestors.push(at);
                at = child;
            }
            if at.position != Position::Fixed {
                return self.hit_test_scrolled(viewport_x, viewport_y, scroll);
            }
            // A fixed box is drawn in the first stacking context on its path (another fixed box, a
            // `relative; z-index: 0` box, ...): that context's `z-index` places it.
            let z_index = self.context_z(path, 0);
            if let Some(mut hit) = at.hit_test_internal(viewport_x, viewport_y, (0.0, 0.0), path.len() as u32, true, (false, false, false)) {
                hit.viewport_fixed = true;
                for ancestor in ancestors.iter().rev() {
                    ancestor.add_as_ancestor(&mut hit);
                }
                held.push((z_index, hit));
            }
        }
        self.top_held_or_page(held, viewport_x, viewport_y, scroll)
    }

    /// The hit among those in held fixed boxes (in tree order, each with
    /// its `z-index`) and the page under them.
    fn top_held_or_page(
        &self,
        held: Vec<(i32, HitTestResult)>,
        viewport_x: f32,
        viewport_y: f32,
        scroll: (f32, f32),
    ) -> Option<HitTestResult> {
        // `max_by_key` keeps the last of equals: the box painted last.
        let top = held.into_iter().max_by_key(|(z_index, _)| *z_index);
        let page = || self.hit_test_internal(viewport_x + scroll.0, viewport_y + scroll.1, (0.0, 0.0), 0, true, (false, false, false));
        match top {
            Some((z_index, hit)) if z_index >= 0 => {
                // Pages with no sticky box pay for nothing here.
                if !self.sticky_paths.borrow().is_empty() {
                    if let Some(over) = page().filter(|p| self.sticky_is_over(p, &hit)) {
                        return Some(over);
                    }
                }
                Some(hit)
            }
            Some((_, hit)) => page().or(Some(hit)),
            None => page(),
        }
    }

    /// Whether the page's hit `page` is in a sticky box painted over the held
    /// fixed box `fixed`. From where their paths part, each side is placed by
    /// the first stacking context on its way down: a higher `z-index` wins,
    /// then the later in the tree. A sticky box is positioned, so the page can
    /// be over a fixed box, and it moves to where the fixed box is.
    fn sticky_is_over(&self, page: &HitTestResult, fixed: &HitTestResult) -> bool {
        let (Some(page_node), Some(fixed_node)) = (page.node_id, fixed.node_id) else {
            return false;
        };
        let Some(fixed_path) = self.path_to_node(fixed_node) else {
            return false;
        };
        self.sticky_paths.borrow().iter().any(|path| {
            let Some(sticky) = path.iter().try_fold(self, |at, &index| at.children.get(index)) else {
                return false;
            };
            // A sticky box in the fixed box, or the fixed box in it, is one
            // stacking context with it.
            if fixed_path.starts_with(path) || path.starts_with(&fixed_path) {
                return false;
            }
            let parted = path.iter().zip(&fixed_path).take_while(|(a, b)| a == b).count();
            let (z, fixed_z) = (self.context_z(path, parted), self.context_z(&fixed_path, parted));
            (z > fixed_z || (z == fixed_z && path.as_slice() > fixed_path.as_slice()))
                && sticky.path_to_node(page_node).is_some()
        })
    }

    /// The `z-index` of the first stacking context on `path` below its first
    /// `parted` steps. The path ends at a sticky or fixed box, which is one.
    fn context_z(&self, path: &[usize], parted: usize) -> i32 {
        let mut at = self;
        for (step, &index) in path.iter().enumerate() {
            let Some(child) = at.children.get(index) else {
                break;
            };
            if step >= parted && at.child_forms_stacking_context(child) {
                return if at.z_index_applies(child) { child.style.z_index } else { 0 };
            }
            at = child;
        }
        0
    }

    /// Whether this box clips what it holds for stacking purposes: an overflow clip (not on `body` or
    /// `html`, whose overflow goes to the viewport while the root's is visible), a `clip` rectangle or a
    /// `clip-path`. A stacking context does not take positioned boxes out from under such a box: they
    /// keep its clip.
    pub(crate) fn clips_for_stacking(&self) -> bool {
        use rustkit_css::Overflow;
        let overflow = (self.style.overflow_x != Overflow::Visible || self.style.overflow_y != Overflow::Visible)
            && !matches!(self.box_type, BoxType::Text(_) | BoxType::LineBreak)
            && !self.identity.as_ref().is_some_and(|id| id.tag == "body" || id.tag == "html");
        overflow || self.style.clip.is_some() || !self.style.clip_path.is_empty()
    }

    /// This box's children in paint order (CSS 2 Appendix E), for the painter and the hit test alike:
    /// negative z-index layers, in-flow content, then floats, the z-index 0 layer and positive z-index
    /// layers, each layer in tree order.
    ///
    /// `lifts`: this box is a stacking context (or the root). It then also takes in, from inside its
    /// children that form no stacking context and do not clip, every positioned box (a flex or grid item
    /// with a z-index included) at its z-index and every stacking context that is not positioned
    /// (opacity, transform, filter, ...) at z-index 0, and such a direct child is painted in the z 0
    /// layer rather than in flow. `reached`: the stacking context above took this box's children of
    /// that kind already, so they are left out here.
    ///
    /// The boxes are named by their place under this box (`StackOrder::boxes`), so the order can be kept
    /// with the layout (`stack_order_kept`) and a lifted box shares the path above it with its siblings.
    pub(crate) fn stack_entries(&self, lifts: bool, reached: bool) -> StackOrder {
        let mut order = StackOrder { flags: (lifts, reached), ..StackOrder::default() };
        for (i, child) in self.children.iter().enumerate() {
            let i = i as u32;
            let context = self.child_forms_stacking_context(child);
            let paint_z = self.child_paint_z(child);
            if reached && (paint_z.is_some() || context) {
                continue;
            }
            let node = order.node(NO_NODE, i);
            let entry = |z: i32, positioned_like: bool| OrderEntry {
                node,
                key: (i, 0),
                z,
                lifted: false,
                context,
                positioned_like,
                held_on_path: false,
                via_len: 0,
            };
            if let Some(z) = paint_z {
                if z < 0 {
                    order.neg.push(entry(z, true));
                } else {
                    order.pos.push(entry(z, true));
                }
            } else if context && lifts {
                order.pos.push(entry(0, true));
            } else if child.float != Float::None {
                // Floats paint between in-flow content and the positioned layers, at 0 as before.
                order.pos.push(entry(0, false));
            } else {
                order.normal.push(entry(0, false));
            }
            if lifts && !context && !child.clips_for_stacking() {
                let mut sub = 0u32;
                let mut path = vec![(node, i)];
                child.lift_into(i, &mut sub, &mut path, child.holds_absolute_boxes() as u32, &mut order);
                order.close(node);
            }
        }
        order.neg.sort_by(|a, b| a.z.cmp(&b.z).then(a.key.cmp(&b.key)));
        order.pos.sort_by(|a, b| a.z.cmp(&b.z).then(a.key.cmp(&b.key)));
        order
    }

    /// `stack_entries` for the hit test, kept with the layout (`LayoutBox::stack_order`).
    pub(crate) fn stack_order_kept(&self, lifts: bool, reached: bool) -> std::sync::Arc<StackOrder> {
        let generation = HIT_GEN.with(|g| g.get());
        let kept = self
            .stack_order
            .0
            .borrow()
            .as_ref()
            .filter(|(g, o)| generation != 0 && *g == generation && o.flags == (lifts, reached))
            .map(|(_, o)| o.clone());
        let order = match kept {
            Some(order) => order,
            None => {
                let order = std::sync::Arc::new(self.stack_entries(lifts, reached));
                if generation != 0 {
                    *self.stack_order.0.borrow_mut() = Some((generation, order.clone()));
                }
                order
            }
        };
        order
    }

    /// The painter's order of this box: the one kept in generation `generation` with these flags, with the
    /// bounds the hit test has read into it (a list rebuilt over the same boxes, after an element scroll,
    /// keeps them: R4 MED C on #1151), else a new one, kept (0: not kept).
    pub(crate) fn paint_stack_order(&self, generation: u64, lifts: bool, reached: bool) -> std::sync::Arc<StackOrder> {
        if generation != 0 {
            let kept = self.stack_order.0.borrow().as_ref().and_then(|(g, o)| {
                (*g == generation && o.flags == (lifts, reached)).then(|| o.clone())
            });
            if let Some(order) = kept {
                return order;
            }
        }
        let order = std::sync::Arc::new(self.stack_entries(lifts, reached));
        if generation != 0 {
            *self.stack_order.0.borrow_mut() = Some((generation, order.clone()));
        }
        order
    }

    /// The positioned boxes and stacking contexts inside this box that belong to the stacking context
    /// above (see `stack_entries`), in tree order: one is taken, and the walk goes on through boxes that
    /// form no stacking context and do not clip. `path` is the boxes from the context's child down to
    /// here, each with its node once something under it is taken (`NO_NODE` before) and its index in its
    /// parent; `holders` counts those that hold absolute boxes.
    fn lift_into(&self, i: u32, sub: &mut u32, path: &mut Vec<(u32, u32)>, holders: u32, order: &mut StackOrder) {
        for (ci, child) in self.children.iter().enumerate() {
            let ci = ci as u32;
            let context = self.child_forms_stacking_context(child);
            let paint_z = self.child_paint_z(child);
            let mut node = NO_NODE;
            if paint_z.is_some() || context {
                *sub += 1;
                let z = paint_z.unwrap_or(0);
                // The boxes above get their nodes the first time one under them is taken.
                for k in 1..path.len() {
                    if path[k].0 == NO_NODE {
                        path[k].0 = order.node(path[k - 1].0, path[k].1);
                    }
                }
                node = order.node(path[path.len() - 1].0, ci);
                let entry = OrderEntry {
                    node,
                    key: (i, *sub),
                    z,
                    lifted: true,
                    context,
                    positioned_like: true,
                    held_on_path: holders > 0,
                    via_len: path.len() as u32,
                };
                if z < 0 {
                    order.neg.push(entry);
                } else {
                    order.pos.push(entry);
                }
            }
            if !context && !child.clips_for_stacking() {
                path.push((node, ci));
                child.lift_into(i, sub, path, holders + child.holds_absolute_boxes() as u32, order);
                order.close(path[path.len() - 1].0);
                path.pop();
            }
        }
    }

    /// Whether `child` is a stacking context. Only an element box can be: a
    /// text run copies its parent's style and an anonymous box is no element.
    pub(crate) fn child_forms_stacking_context(&self, child: &LayoutBox) -> bool {
        use rustkit_css::Position as Css;
        if matches!(child.box_type, BoxType::Text(_) | BoxType::AnonymousBlock | BoxType::LineBreak) {
            return false;
        }
        let style = &child.style;
        let fixed_or_sticky = child.position == Position::Fixed || matches!(style.position, Css::Fixed | Css::Sticky);
        fixed_or_sticky
            || (style.z_index_declared && self.z_index_applies(child))
            || style.opacity < 1.0
            || !style.transform.ops.is_empty()
            || style.translate.is_some()
            || style.rotate.is_some()
            || style.scale.is_some()
            || !style.filter.is_empty()
            || !style.clip_path.is_empty()
            || style.mask.images.iter().any(|image| *image != rustkit_css::BackgroundImage::None)
            || style.will_change_holds_fixed
            || style.contain_holds_fixed
            || style.stacks != 0
    }

    /// Whether a `z-index` on `child` counts: on a positioned box or an item of
    /// this flex or grid box. Elsewhere its stacking context sits at level 0.
    pub(crate) fn z_index_applies(&self, child: &LayoutBox) -> bool {
        child.position != Position::Static
            || child.style.position != rustkit_css::Position::Static
            || matches!(
                self.style.display,
                rustkit_css::Display::Flex
                    | rustkit_css::Display::InlineFlex
                    | rustkit_css::Display::Grid
                    | rustkit_css::Display::InlineGrid
            )
    }

    /// The child indices from this box to the first box of `node`.
    pub(crate) fn path_to_node(&self, node: usize) -> Option<Vec<usize>> {
        if self.node_id == Some(node) {
            return Some(Vec::new());
        }
        self.children.iter().enumerate().find_map(|(index, child)| {
            let mut path = child.path_to_node(node)?;
            path.insert(0, index);
            Some(path)
        })
    }

    /// A hit on this box, the root of the layout, for the root element
    /// `node_id`, whether or not it is a target: what a point of the window
    /// lands on when no box there is one (`body { pointer-events: none }`
    /// under an open menu).
    pub fn hit_as_root_element(&self, node_id: usize, x: f32, y: f32) -> Option<HitTestResult> {
        let mut hit = self.as_hit(x, y, 0);
        hit.node_id = Some(node_id);
        hit.link_href = None;
        Some(hit)
    }

    /// This box's transform in layout coordinates, about its
    /// `transform-origin`, as the painter draws it (`PushTransform`, the
    /// renderer's `affine_about_origin`): `None` when it has none.
    pub(crate) fn own_transform(&self) -> Option<[f32; 6]> {
        let transform = self.style.effective_transform();
        if transform.is_identity() {
            return None;
        }
        let border_box = self.dimensions.border_box();
        let m = transform.to_matrix(border_box.width, border_box.height);
        let origin = &self.style.transform_origin;
        let ox = border_box.x + origin.x.to_px(16.0, rustkit_css::root_font_px(), border_box.width);
        let oy = border_box.y + origin.y.to_px(16.0, rustkit_css::root_font_px(), border_box.height);
        // T(origin) · m · T(-origin)
        Some([
            m[0],
            m[1],
            m[2],
            m[3],
            m[4] + ox - (m[0] * ox + m[2] * oy),
            m[5] + oy - (m[1] * ox + m[3] * oy),
        ])
    }

    /// Whether the boxes inside this one are in a transformed box, where a
    /// fixed box moves with the page (the painter's `transformed_ancestors`).
    pub(crate) fn transforms_descendants(&self) -> bool {
        !self.style.effective_transform().is_identity()
    }

    /// The fixed boxes under this box move with it and with the page: it
    /// transforms them, or is their containing block (`holds_fixed_boxes`).
    pub(crate) fn carries_fixed_boxes(&self) -> bool {
        self.transforms_descendants() || self.holds_fixed_boxes()
    }

    /// Whether a point in this box can land on it: not when it is not
    /// shown, and not when it is `pointer-events: none`. Both inherit and
    /// a descendant can undo either, so its children are tested all the same.
    fn is_hit_target(&self) -> bool {
        self.style.visibility == rustkit_css::Visibility::Visible
            && self.style.pointer_events == rustkit_css::PointerEvents::Auto
    }

    /// The fixed boxes under this one that the scroll does not move (the
    /// ones `hit_test_held_fixed` tests), in tree order, each as the child
    /// indices that lead to it from here. The engine asks once per layout
    /// and hands them to `hit_test_scrolled_with`, so a page with none
    /// pays for no walk and a page with some pays for it once.
    pub fn held_fixed_paths(&self) -> Vec<Vec<usize>> {
        let mut paths = Vec::new();
        self.collect_held_fixed(&mut Vec::new(), &mut paths);
        paths
    }

    fn collect_held_fixed(&self, at: &mut Vec<usize>, paths: &mut Vec<Vec<usize>>) {
        if self.carries_fixed_boxes() {
            return;
        }
        for (index, child) in self.children.iter().enumerate() {
            at.push(index);
            if child.position == Position::Fixed {
                paths.push(at.clone());
            }
            // A fixed box inside this one is held too: the window, not
            // its fixed ancestor, is its containing block, so it can lie
            // outside that ancestor's box (a 0x0 fixed container holding
            // a full-window overlay).
            child.collect_held_fixed(at, paths);
            at.pop();
        }
    }

    /// Collect a hit at the point, with its `z-index`, for each fixed box
    /// the scroll does not move, in tree order. A fixed box inside another
    /// is one of them (`collect_held_fixed`), placed by the outermost
    /// one's `z-index` (`outer_z`).
    fn hit_test_held_fixed(&self, x: f32, y: f32, depth: u32, hits: &mut Vec<(i32, HitTestResult)>) {
        self.hit_test_held_fixed_in(x, y, depth, None, hits)
    }

    fn hit_test_held_fixed_in(
        &self,
        x: f32,
        y: f32,
        depth: u32,
        outer_z: Option<i32>,
        hits: &mut Vec<(i32, HitTestResult)>,
    ) {
        if self.carries_fixed_boxes() {
            return;
        }
        let first = hits.len();
        for child in &self.children {
            let fixed = child.position == Position::Fixed;
            // The first stacking context on the way down places what is inside it (a fixed box in a
            // `relative; z-index: 0` box sits at 0 there, whatever its own z-index).
            let context_z = outer_z.or_else(|| {
                self.child_forms_stacking_context(child)
                    .then(|| if self.z_index_applies(child) { child.style.z_index } else { 0 })
            });
            if fixed {
                if let Some(mut hit) = child.hit_test_internal(x, y, (0.0, 0.0), depth + 1, true, (false, false, false)) {
                    hit.viewport_fixed = true;
                    hits.push((context_z.unwrap_or(child.z_index), hit));
                }
            }
            child.hit_test_held_fixed_in(x, y, depth + 1, context_z, hits);
        }
        for (_, hit) in &mut hits[first..] {
            self.add_as_ancestor(hit);
        }
    }

    /// Add this box to the path of a hit in one of its descendants.
    fn add_as_ancestor(&self, result: &mut HitTestResult) {
        result.ancestors.push(HitTestAncestor {
            box_type: self.box_type.clone(),
            border_box: self.dimensions.border_box(),
            content_box: self.dimensions.content,
            z_index: self.z_index,
            position: self.position,
        });
        // Nearest link wins: only fill in from an ancestor if no
        // closer box already supplied one.
        if result.link_href.is_none() {
            result.link_href = self.link_href.clone();
        }
        // Same for the node: an anonymous box (a line, a text run
        // laid out without one) is hit on behalf of its nearest
        // ancestor that has a DOM node, or a click on it reaches no
        // element at all.
        if result.node_id.is_none() {
            result.node_id = self.node_id;
        }
    }

    /// Whether this box clips what it holds for hit testing, as it clips
    /// the painting: any `overflow` but `visible`. The root and the body
    /// hand theirs to the viewport.
    fn clips_hit_overflow(&self) -> bool {
        use rustkit_css::Overflow;
        (self.style.overflow_x != Overflow::Visible || self.style.overflow_y != Overflow::Visible)
            && !matches!(self.box_type, BoxType::Text(_) | BoxType::LineBreak)
            && !self.identity.as_ref().is_some_and(|id| id.tag == "body" || id.tag == "html")
    }

    /// Find, for every box of this layout, whether anything under it can
    /// be hit outside its border box (`hit_overflow`). A box outside its
    /// ancestor's box is still hit (an absolutely positioned menu under a
    /// short header, a float in a zero-height parent, content taller than
    /// an `overflow: visible` box), so the hit test cannot stop at a box
    /// the point is outside of unless it knows nothing of it reaches
    /// there. Made at the first hit test of a layout (the engine calls
    /// `forget_hit_overflow` when it stores or patches one).
    ///
    /// A clipping box keeps its in-flow content in; an absolute box under
    /// it gets out when its containing block is further up. A transformed
    /// or sticky box moves without a layout, so the boxes above one are
    /// always looked into.
    pub fn mark_hit_overflow(&self) {
        self.hit_reach();
    }

    /// The boxes of this layout changed (a new layout, a patched one, an
    /// animation frame): the next hit test from this root marks them
    /// again. The marks cost one walk, so they are made when a point asks.
    pub fn forget_hit_overflow(&self) {
        self.hit_overflow.set(0);
        // The kept paint orders are of the old boxes too.
        self.stack_gen.0.set(NEXT_STACK_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    }

    /// This root's generation for kept paint orders, started when first asked.
    pub(crate) fn tree_gen(&self) -> u64 {
        if self.stack_gen.0.get() == 0 {
            self.stack_gen.0.set(NEXT_STACK_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        }
        self.stack_gen.0.get()
    }

    /// The marks, made if this root has none.
    fn ensure_hit_overflow(&self) -> HitGen {
        if self.hit_overflow.get() == 0 {
            self.mark_hit_overflow();
        }
        HitGen::enter(self.tree_gen())
    }

    fn hit_reach(&self) -> HitReach {
        let own = self.dimensions.border_box();
        let (mut flow, mut absolute, mut fixed, mut below_moves) = (None, None, None, false);
        for child in &self.children {
            let reach = child.hit_reach();
            below_moves |= reach.moves;
            match child.position {
                Position::Absolute => absolute = union_reach(absolute, reach.flow),
                Position::Fixed => fixed = union_reach(fixed, reach.flow),
                _ => flow = union_reach(flow, reach.flow),
            }
            absolute = union_reach(absolute, reach.absolute);
            fixed = union_reach(fixed, reach.fixed);
        }
        let clips = self.clips_hit_overflow();
        let mut reach = Some(own);
        if !clips {
            reach = union_reach(reach, flow);
        }
        // The absolute (fixed) boxes this box is the containing block of
        // are its own overflow from here up, or clipped by it.
        if self.holds_absolute_boxes() {
            if !clips {
                reach = union_reach(reach, absolute);
            }
            absolute = None;
        }
        if self.carries_fixed_boxes() {
            if !clips {
                reach = union_reach(reach, fixed);
            }
            fixed = None;
        }
        let outside = |r: Option<Rect>| {
            r.is_some_and(|r| r.x < own.x || r.y < own.y || r.right() > own.right() || r.bottom() > own.bottom())
        };
        let reaches_out = below_moves || outside(reach) || outside(absolute) || outside(fixed);
        self.hit_overflow.set(if reaches_out { 2 } else { 1 });
        let moves = self.own_transform().is_some() || self.sticky_rule.get().is_some();
        HitReach { flow: reach, absolute, fixed, moves: below_moves || moves }
    }

    /// Internal hit test that tracks depth. `skip_held_fixed` leaves out
    /// the fixed boxes the scroll does not move (`hit_test_scrolled` tests
    /// those with the viewport point). `escaped` is what static scrollers
    /// since the nearest containing block of absolute boxes added to the
    /// point: an absolute box under them is not in their scrolling box.
    /// `clipped` says the point is outside a clipping ancestor: for this
    /// box, and for the absolute boxes under it whose containing block is
    /// above it. A clipped box is not hit; an absolute box under it whose
    /// containing block is outside the clip still is.
    fn hit_test_internal(
        &self,
        x: f32,
        y: f32,
        escaped: (f32, f32),
        depth: u32,
        skip_held_fixed: bool,
        clipped: (bool, bool, bool),
    ) -> Option<HitTestResult> {
        self.hit_test_in(x, y, escaped, depth, skip_held_fixed, clipped, (true, false))
    }

    /// `hit_test_internal` with this box's place in the stacking order (`stack_entries`'s `lifts` and
    /// `reached`): children are tested in the painter's order, topmost first.
    #[allow(clippy::too_many_arguments)]
    fn hit_test_in(
        &self,
        x: f32,
        y: f32,
        escaped: (f32, f32),
        depth: u32,
        skip_held_fixed: bool,
        clipped: (bool, bool, bool),
        stacking: (bool, bool),
    ) -> Option<HitTestResult> {
        // A transformed box and its descendants are drawn moved
        // (`PushTransform`): the point is taken back to where they are
        // laid out. A box squashed flat (`scale(0)`) is drawn nowhere.
        let (x, y) = match self.own_transform() {
            Some(m) => invert_affine(m).map(|inv| apply_affine(inv, x, y))?,
            None => (x, y),
        };
        // A sticky box and its descendants are drawn moved, in the same way.
        let shift = self.sticky_shift.get();
        let (x, y) = (x - shift.0, y - shift.1);

        // A `clip-path` clips hit testing as it clips painting (CSS Masking
        // 1 §5): outside the shape neither the box nor what it holds is hit,
        // whatever its bounding box. Rem lengths in it read a 16px root here.
        if !self.style.clip_path.is_empty() {
            if let Some(shape) = DisplayList::new().clip_path_clip(self) {
                if !shape.contains(x, y) {
                    return None;
                }
            }
        }

        // Get the border box for this element
        let border_box = self.dimensions.border_box();

        // Outside our border box the point can still be on something we
        // hold: a box that overflows us. `mark_hit_overflow` says when
        // nothing does.
        let inside = border_box.contains(x, y);
        if !inside && self.hit_overflow.get() == 1 {
            return None;
        }
        let flow_clipped =
            clipped.0 || (self.clips_hit_overflow() && !self.dimensions.padding_box().contains(x, y));
        let absolute_clipped = if self.holds_absolute_boxes() { flow_clipped } else { clipped.1 };
        // Fixed boxes are clipped as their containing block is: the viewport (nothing), or the nearest box
        // that holds fixed boxes (a transform, a filter, ...), with the clips above it.
        let fixed_clipped = if self.holds_fixed_boxes() { flow_clipped } else { clipped.2 };

        // Check children in reverse paint order (topmost first)
        let skip_held_fixed = skip_held_fixed && !self.carries_fixed_boxes();
        let (lifts, reached) = stacking;
        let passes_lift = lifts || reached;
        // What this box's own scroll adds to the point, for its children.
        let scroll = self.element_scroll.get();
        let (inner_x, inner_y) = (x + scroll.0, y + scroll.1);
        let inner_escaped = if self.holds_absolute_boxes() {
            (0.0, 0.0)
        } else {
            (escaped.0 + scroll.0, escaped.1 + scroll.1)
        };
        // The boxes between a lifted box and this one neither move nor clip what they hold (the walk
        // stops at those), so the point is theirs as it is here; with no scroll escaped, a box among them
        // that holds nothing outside itself and misses the point rules out every box under it.
        // Each entry's own bounds rule it out too, before its box is read: the point is the entry's own
        // here (no scroll escaped), and a box with bounds neither moves nor holds anything outside them.
        let order = self.stack_order_kept(lifts, reached);
        let prune = inner_escaped == (0.0, 0.0);
        let (missed, boxes) = order.scan(self, (inner_x, inner_y), prune);
        for e in order.rev_entries() {
            if missed[e.node as usize] {
                continue;
            }
            let Some(b) = boxes[e.node as usize] else { continue };
            let entry = StackEntry {
                b,
                lifted: e.lifted,
                context: e.context,
                positioned_like: e.positioned_like,
                held_on_path: e.held_on_path,
                via_len: e.via_len,
            };
            let child = entry.b;
            if skip_held_fixed && child.position == Position::Fixed {
                continue;
            }
            // A box lifted past the box that holds the absolute boxes under it (`held_on_path`), a fixed box
            // apart, is tested as in-flow content here: the context's clips and scroll apply to it and to
            // the absolute boxes in it, which escape nothing above (R3 HIGH 7 on #1151).
            let held_here = entry.held_on_path && child.position != Position::Fixed;
            let out_of_flow = !held_here && matches!(child.position, Position::Absolute | Position::Fixed);
            let (child_x, child_y, child_escaped) = if out_of_flow {
                (inner_x - inner_escaped.0, inner_y - inner_escaped.1, (0.0, 0.0))
            } else if held_here {
                (inner_x, inner_y, (0.0, 0.0))
            } else {
                (inner_x, inner_y, inner_escaped)
            };
            // Under a scroll this box escapes, the scan skips nothing; a child of this box is still skipped by
            // its own box at its own point (the test `hit_test_in` starts with, without its transform).
            if !prune
                && e.via_len == 0
                && child.hit_overflow.get() == 1
                && !child.holds_fixed_boxes()
                && child.sticky_rule.get().is_none()
                && !child.dimensions.border_box().contains(child_x, child_y)
            {
                continue;
            }
            let child_clipped = match child.position {
                _ if held_here => (flow_clipped, flow_clipped, fixed_clipped),
                Position::Absolute => (absolute_clipped, absolute_clipped, fixed_clipped),
                Position::Fixed => (fixed_clipped, fixed_clipped, fixed_clipped),
                _ => (flow_clipped, absolute_clipped, fixed_clipped),
            };
            let child_depth = depth + 1 + entry.via_len;
            let stacking = entry.child_flags(passes_lift);
            if let Some(mut result) =
                child.hit_test_in(child_x, child_y, child_escaped, child_depth, skip_held_fixed, child_clipped, stacking)
            {
                // A box taken in from inside a child: the boxes between are its ancestors too.
                let mut below = child;
                let mut up = order.nodes[e.node as usize].0;
                while up != NO_NODE {
                    let Some(between) = boxes[up as usize] else { break };
                    between.note_scroller_of_hit(below, &mut result);
                    between.add_as_ancestor(&mut result);
                    below = between;
                    up = order.nodes[up as usize].0;
                }
                let child = below;
                self.note_scroller_of_hit(child, &mut result);
                // Found a hit in a child - add ourselves to the path
                self.add_as_ancestor(&mut result);
                return Some(result);
            }
        }

        // No child was hit, so we are the target, if we can be one: a
        // see-through overlay or a closed menu leaves the point to
        // whatever is under it.
        if !inside || clipped.0 || !self.is_hit_target() {
            return None;
        }

        Some(self.as_hit(x, y, depth))
    }

    /// This box as the target of a hit at the point.
    fn as_hit(&self, x: f32, y: f32, depth: u32) -> HitTestResult {
        let border_box = self.dimensions.border_box();
        // Detect if element is scrollable by checking overflow style
        let is_scrollable = self.detect_overflow();

        HitTestResult {
            box_type: self.box_type.clone(),
            border_box,
            content_box: self.dimensions.content,
            padding_box: self.dimensions.padding_box(),
            local_x: x - border_box.x,
            local_y: y - border_box.y,
            depth,
            ancestors: Vec::new(),
            z_index: self.z_index,
            position: self.position,
            is_scrollable,
            link_href: self.link_href.clone(),
            node_id: self.node_id,
            cursor: self.style.cursor,
            viewport_fixed: false,
            scrollers: if self.is_element_scroller() { self.node_id.into_iter().collect() } else { Vec::new() },
            scroller_gap: ScrollerGap::None,
        }
    }

    /// Detect if this element has overflow and should be scrollable.
    fn detect_overflow(&self) -> bool {
        use rustkit_css::Overflow;

        // Check if overflow is set to scroll or auto
        let has_overflow_style = matches!(self.style.overflow_x, Overflow::Scroll | Overflow::Auto)
            || matches!(self.style.overflow_y, Overflow::Scroll | Overflow::Auto);

        if !has_overflow_style {
            return false;
        }

        // Check if content actually overflows the container
        let padding_box = self.dimensions.padding_box();
        let mut content_width = 0.0_f32;
        let mut content_height = 0.0_f32;

        // Calculate total content size including children
        for child in &self.children {
            let child_box = child.dimensions.margin_box();
            content_width = content_width.max(child_box.x + child_box.width - padding_box.x);
            content_height = content_height.max(child_box.y + child_box.height - padding_box.y);
        }

        // Element is scrollable if content exceeds container
        content_width > padding_box.width || content_height > padding_box.height
    }

    /// Check if a point is within the border box.
    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        self.dimensions.border_box().contains(x, y)
    }

    /// Get all elements at a point (including overlapping elements).
    pub fn hit_test_all(&self, x: f32, y: f32) -> Vec<HitTestResult> {
        let mut results = Vec::new();
        self.hit_test_all_internal(x, y, 0, &mut results);
        results
    }

    /// Internal hit test that collects all results.
    fn hit_test_all_internal(&self, x: f32, y: f32, depth: u32, results: &mut Vec<HitTestResult>) {
        // Where `hit_test_internal` looks: a transformed box where it is drawn.
        let (x, y) = match self.own_transform() {
            Some(m) => match invert_affine(m) {
                Some(inv) => apply_affine(inv, x, y),
                None => return,
            },
            None => (x, y),
        };
        let border_box = self.dimensions.border_box();

        if !border_box.contains(x, y) {
            return;
        }

        // Add this element
        results.push(HitTestResult {
            box_type: self.box_type.clone(),
            border_box,
            content_box: self.dimensions.content,
            padding_box: self.dimensions.padding_box(),
            local_x: x - border_box.x,
            local_y: y - border_box.y,
            depth,
            ancestors: Vec::new(),
            z_index: self.z_index,
            position: self.position,
            is_scrollable: false,
            link_href: self.link_href.clone(),
            node_id: self.node_id,
            cursor: self.style.cursor,
            viewport_fixed: false,
            scrollers: Vec::new(),
            scroller_gap: ScrollerGap::None,
        });

        // Check all children
        let scroll = self.element_scroll.get();
        for child in &self.children {
            child.hit_test_all_internal(x + scroll.0, y + scroll.1, depth + 1, results);
        }
    }
}

/// A point under a 2D affine `[a, b, c, d, e, f]` (the painter's layout).
pub(crate) fn apply_affine(m: [f32; 6], x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// The inverse of a 2D affine, or `None` when it has none (it squashes
/// the plane onto a line or a point).
pub(crate) fn invert_affine(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-6 {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

/// While a hit passes up the tree: which boxes above it do not scroll it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollerGap {
    None,
    /// An absolute box: up to its containing block.
    ToContainingBlock,
    /// A fixed box: up to a transform, or for good.
    ToTransform,
}

/// No node: a box of the stacking context itself (`StackOrder::nodes`).
const NO_NODE: u32 = u32::MAX;

/// A stacking context's paint order (`LayoutBox::stack_entries`), its boxes named by their place in the
/// tree so the order can be kept with the layout.
#[derive(Debug, Default)]
pub struct StackOrder {
    /// The `(lifts, reached)` it was made for.
    flags: (bool, bool),
    /// Every box an entry names, and every box between a lifted one and the context: its parent's node
    /// (`NO_NODE` for the context itself) and its index there. A parent comes before its children.
    nodes: Vec<(u32, u32)>,
    /// Each node's descendants are the nodes after it up to (not including) this index: the walk makes a
    /// node before any node under it and finishes its subtree before the next one.
    ends: Vec<u32>,
    /// For the hit test, filled as its scans first reach each node (`missed_at`): the node's border box
    /// when the box holds nothing outside it and does not move what it paints (no transform, not sticky),
    /// so a point outside it misses the box and all it holds.
    bounds: std::sync::Mutex<Vec<Bound>>,
    neg: Vec<OrderEntry>,
    normal: Vec<OrderEntry>,
    pos: Vec<OrderEntry>,
}

/// A node's bounds for the hit test (`StackOrder::bounds`).
#[derive(Debug, Clone, Copy)]
enum Bound {
    /// Not read yet.
    Unknown,
    /// The box has to be asked: it moves what it paints or holds something outside itself.
    Open,
    /// A point outside this rect misses the box and everything it holds.
    Closed(Rect),
}

impl Bound {
    /// Read once the boxes are marked (`LayoutBox::hit_overflow`). `holds_fixed_boxes` covers every
    /// transform (filters only lose their bounds), read from the style without building the matrix.
    fn of(b: &LayoutBox) -> Self {
        if b.hit_overflow.get() == 1 && !b.holds_fixed_boxes() && b.sticky_rule.get().is_none() {
            Bound::Closed(b.dimensions.border_box())
        } else {
            Bound::Open
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct OrderEntry {
    node: u32,
    key: (u32, u32),
    z: i32,
    lifted: bool,
    context: bool,
    positioned_like: bool,
    held_on_path: bool,
    via_len: u32,
}

impl StackOrder {
    fn node(&mut self, parent: u32, index: u32) -> u32 {
        self.nodes.push((parent, index));
        self.ends.push(self.nodes.len() as u32);
        (self.nodes.len() - 1) as u32
    }

    /// The walk under `node` is done: its subtree ends here.
    fn close(&mut self, node: u32) {
        if node != NO_NODE {
            self.ends[node as usize] = self.nodes.len() as u32;
        }
    }

    /// The box of each node, under `owner` (the box this order was made for).
    pub(crate) fn boxes<'a>(&self, owner: &'a LayoutBox) -> Vec<&'a LayoutBox> {
        let mut boxes: Vec<&'a LayoutBox> = Vec::with_capacity(self.nodes.len());
        for &(parent, index) in &self.nodes {
            let above = if parent == NO_NODE { owner } else { boxes[parent as usize] };
            boxes.push(&above.children[index as usize]);
        }
        boxes
    }

    /// The three layers (negative, in flow, the rest), with their boxes (`boxes`).
    pub(crate) fn entries<'a>(&self, boxes: &[&'a LayoutBox]) -> (Vec<StackEntry<'a>>, Vec<StackEntry<'a>>, Vec<StackEntry<'a>>) {
        let layer = |list: &[OrderEntry]| -> Vec<StackEntry<'a>> {
            list.iter()
                .map(|e| StackEntry {
                    b: boxes[e.node as usize],
                    lifted: e.lifted,
                    context: e.context,
                    positioned_like: e.positioned_like,
                    held_on_path: e.held_on_path,
                    via_len: e.via_len,
                })
                .collect()
        };
        (layer(&self.neg), layer(&self.normal), layer(&self.pos))
    }

    /// One scan of the nodes for a point (in the context's space): for each node, whether the point misses it
    /// and all it holds (it, or a box above it, has bounds (`Bound`) the point is outside), and the box of
    /// every node the scan reached. A missed node's subtree is skipped whole; a node's bounds are read only
    /// the first time a scan reaches it (the boxes must be marked). With `prune` off, every node is reached
    /// and none is missed.
    pub(crate) fn scan<'a>(&self, owner: &'a LayoutBox, point: (f32, f32), prune: bool) -> (Vec<bool>, Vec<Option<&'a LayoutBox>>) {
        let n = self.nodes.len();
        let mut missed = vec![false; n];
        let mut boxes: Vec<Option<&'a LayoutBox>> = vec![None; n];
        let mut bounds = self.bounds.lock().unwrap_or_else(|e| e.into_inner());
        if bounds.len() != n {
            bounds.clear();
            bounds.resize(n, Bound::Unknown);
        }
        // The boxes above the node being read, each with the end of its subtree.
        let mut above: Vec<(usize, &'a LayoutBox)> = Vec::new();
        let mut i = 0;
        while i < n {
            while above.last().is_some_and(|&(end, _)| end <= i) {
                above.pop();
            }
            let (parent, index) = self.nodes[i];
            let holder = if parent == NO_NODE { owner } else { above[above.len() - 1].1 };
            let b = &holder.children[index as usize];
            boxes[i] = Some(b);
            let end = self.ends[i] as usize;
            if prune {
                if let Bound::Unknown = bounds[i] {
                    bounds[i] = Bound::of(b);
                }
                if let Bound::Closed(r) = bounds[i] {
                    if !r.contains(point.0, point.1) {
                        missed[i..end].fill(true);
                        i = end;
                        continue;
                    }
                }
            }
            above.push((end, b));
            i += 1;
        }
        (missed, boxes)
    }

    /// The entries from the top of the paint order down.
    fn rev_entries(&self) -> impl Iterator<Item = &OrderEntry> {
        self.neg.iter().chain(self.normal.iter()).chain(self.pos.iter()).rev()
    }

}

/// One box in a stacking context's paint order (`StackOrder::entries`).
#[derive(Debug, Clone)]
pub struct StackEntry<'a> {
    /// The box to paint or hit test.
    pub(crate) b: &'a LayoutBox,
    /// Taken from inside a child (the `via_len` boxes between are its ancestors too).
    pub(crate) lifted: bool,
    /// It is a stacking context.
    pub(crate) context: bool,
    /// Positioned, a z-indexed item, or a stacking context: paints over the outlines so far.
    pub(crate) positioned_like: bool,
    /// Lifted, and a box between it and the context holds absolute boxes: an absolute box's containing
    /// block is inside the context, so the context's clips (and its scroll) apply to it.
    pub(crate) held_on_path: bool,
    /// How many boxes are between it and the context.
    pub(crate) via_len: u32,
}

impl StackEntry<'_> {
    /// `(lifts, reached)` for this box's own children: it lifts when it is a stacking context; its
    /// children were taken by the context above when it is not one, does not clip, and was reached.
    pub(crate) fn child_flags(&self, passes_lift: bool) -> (bool, bool) {
        (self.context, !self.context && !self.b.clips_for_stacking() && (self.lifted || passes_lift))
    }
}

/// Result of a hit test operation.
#[derive(Debug, Clone)]
pub struct HitTestResult {
    /// The element scrollers whose scroll moves the hit box, innermost first,
    /// the box itself first if it is one (`Engine::scroll_at`).
    pub scrollers: Vec<usize>,
    /// See `ScrollerGap`.
    pub scroller_gap: ScrollerGap,
    /// The type of the hit box.
    pub box_type: BoxType,
    /// The border box of the hit element.
    pub border_box: Rect,
    /// The content box of the hit element.
    pub content_box: Rect,
    /// The padding box of the hit element.
    pub padding_box: Rect,
    /// X coordinate relative to the border box.
    pub local_x: f32,
    /// Y coordinate relative to the border box.
    pub local_y: f32,
    /// Depth in the layout tree (0 = root).
    pub depth: u32,
    /// Ancestor chain from parent to root.
    pub ancestors: Vec<HitTestAncestor>,
    /// Z-index of the hit element.
    pub z_index: i32,
    /// Position property of the hit element.
    pub position: Position,
    /// Whether the element is scrollable.
    pub is_scrollable: bool,
    /// `href` of the nearest `<a href>` ancestor (or the hit box itself).
    /// A click on a link's text, or on an image nested inside it, resolves
    /// to the same link — which is what makes a hit test navigable without
    /// walking back into the DOM.
    pub link_href: Option<String>,
    /// Raw `NodeId` of the hit box's DOM node, if it had one. Unlike
    /// `link_href` this is NOT inherited from ancestors: the caller wants
    /// the element actually under the cursor.
    pub node_id: Option<usize>,
    /// The hit box's computed `cursor` (CH2.E4; a text run's is its
    /// element's).
    pub cursor: rustkit_css::Cursor,
    /// The hit is in a `position: fixed` box the page's scroll does not
    /// move (`LayoutBox::hit_test_scrolled`): its boxes are where the
    /// window shows them, with no scroll to add.
    pub viewport_fixed: bool,
}

impl HitTestResult {
    /// Check if the hit was in the content area.
    pub fn is_in_content(&self) -> bool {
        self.content_box.contains(
            self.border_box.x + self.local_x,
            self.border_box.y + self.local_y,
        )
    }

    /// Check if the hit was in the padding area.
    pub fn is_in_padding(&self) -> bool {
        let abs_x = self.border_box.x + self.local_x;
        let abs_y = self.border_box.y + self.local_y;
        self.padding_box.contains(abs_x, abs_y) && !self.content_box.contains(abs_x, abs_y)
    }

    /// Check if the hit was in the border area.
    pub fn is_in_border(&self) -> bool {
        let abs_x = self.border_box.x + self.local_x;
        let abs_y = self.border_box.y + self.local_y;
        self.border_box.contains(abs_x, abs_y) && !self.padding_box.contains(abs_x, abs_y)
    }
}

/// Information about an ancestor in the hit test path.
#[derive(Debug, Clone)]
pub struct HitTestAncestor {
    /// Box type.
    pub box_type: BoxType,
    /// Border box.
    pub border_box: Rect,
    /// Content box.
    pub content_box: Rect,
    /// Z-index.
    pub z_index: i32,
    /// Position property.
    pub position: Position,
}
