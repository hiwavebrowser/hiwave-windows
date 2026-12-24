use super::*;

impl Engine {
    /// Scroll a view by the given delta (the user's wheel, keys or scrollbar).
    ///
    /// Returns true if the offset changed. A changed offset is presented
    /// here, before the page is told, so the caller has nothing to draw.
    pub fn scroll_view(
        &mut self,
        id: EngineViewId,
        delta_x: f32,
        delta_y: f32,
    ) -> Result<bool, EngineError> {
        self.scroll_view_with_commit(id, delta_x, delta_y, None, |_| {})
    }

    /// On a content thread, render queues the frame on the engine's own
    /// channel. Let the endpoint forward it before any scroll script runs.
    pub(crate) fn scroll_view_with_commit(
        &mut self,
        id: EngineViewId,
        delta_x: f32,
        delta_y: f32,
        step: Option<WheelStep>,
        publish: impl FnOnce(&mut Self),
    ) -> Result<bool, EngineError> {
        let _hold = wgate::hold("scroll");
        // The frame log: a scroll with no wheel before it (keys, the scrollbar).
        let _input_scope = frame_log::note_scroll(delta_x, delta_y);
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;

        let old_offset = view.scroll_offset;

        // Apply scroll delta (negative delta_y means scroll down in most UIs)
        let new_x = (view.scroll_offset.0 + delta_x)
            .max(0.0)
            .min(view.max_scroll_offset.0);
        let new_y = (view.scroll_offset.1 - delta_y) // Invert Y for natural scrolling
            .max(0.0)
            .min(view.max_scroll_offset.1);

        view.scroll_offset = match step.and_then(|s| s.position) {
            Some((x, y)) => (x.min(view.max_scroll_offset.0), y.min(view.max_scroll_offset.1)),
            None => (new_x, new_y),
        };

        if view.scroll_offset == old_offset {
            return Ok(false);
        }
        let (offset, max) = (view.scroll_offset, view.max_scroll_offset);
        debug!(?id, ?old_offset, new_offset = ?offset, "View scrolled");

        // The frame moves first, from the display list as it stands: scroll
        // is a render-time translate, so nothing has to be laid out for it.
        // The page hears the scroll after that, and the relayout its
        // listeners cause follows with a frame of its own. Until 2026-10-14
        // the order was the reverse, and a wheel event waited for the
        // page's scroll handlers and their relayout (about 500 ms each on
        // eBay search) before anything moved. A failed draw is not the
        // scroll's failure: the frame on record is stale, so the next wake
        // draws it (`render_changed_views`).
        if let Err(e) = self.render_step(id, step) {
            debug!(?id, ?e, "Render at the new scroll offset failed; the next wake draws it");
        } else if self.presenter.is_none() {
            publish(self);
        }
        if let Some(doc) = self.views.get_mut(&id).map(|v| &mut v.doc) {
            if let Some(bindings) = doc.bindings.as_ref().filter(|_| !doc.script_retired) {
                let _loan = forced_reuse::LayoutLoan::new(&mut doc.layout, &doc.lay);
                bindings.set_scroll_state(offset, max);
                // The page hears the scroll, and its observers report.
                bindings.notify_scrolled();
            }
        }
        self.flush_script_dom_writes(id, Some(RelayoutCause::Scroll))?;

        Ok(true)
    }

    /// Scroll by a wheel over a VIEWPORT point: the innermost scroller under
    /// the point that can move that way takes all of it, and the window takes
    /// it when none can. A run of wheels (steps under `WHEEL_GESTURE_HOLD`
    /// apart) stays on what the first one moved while that can still take
    /// the wheel, so a box coming under the pointer does not catch a page's
    /// flick. The moment the held target cannot move for a step, on any
    /// axis, the step is routed as if there were no hold and what it moves
    /// becomes the held target: a box at its end hands on at once, as
    /// Chromium does.
    ///
    /// The hold is for the steps of a gesture only (WHL2): a trackpad's
    /// scroll, which the platform marks with a phase. A wheel on its own (a
    /// mouse's notch) goes to what is under the pointer however soon after
    /// the last one, as in Chrome, and so does the first step of a gesture
    /// after such a wheel. `scroll_at` is a step of a gesture; `wheel_at`
    /// takes which it is.
    ///
    /// Returns true if an offset changed. The frame is presented here, as in
    /// `scroll_view`.
    pub fn scroll_at(
        &mut self,
        id: EngineViewId,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
    ) -> Result<bool, EngineError> {
        self.wheel_at(id, x, y, delta_x, delta_y, true)
    }

    /// A wheel over a viewport point (`scroll_at` has the rules); `gesture`
    /// says whether it is a step of a gesture or a wheel on its own.
    pub fn wheel_at(
        &mut self,
        id: EngineViewId,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        gesture: bool,
    ) -> Result<bool, EngineError> {
        self.wheel_phase_at(id, x, y, delta_x, delta_y, gesture, false)
    }

    /// [`Engine::wheel_at`] for a wheel the platform says begins a gesture
    /// (`began`): the first wheel of a new scroll sequence, however soon
    /// it follows the last one.
    #[allow(clippy::too_many_arguments)]
    pub fn wheel_phase_at(
        &mut self,
        id: EngineViewId,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        gesture: bool,
        began: bool,
    ) -> Result<bool, EngineError> {
        self.wheel_with_commit(id, x, y, delta_x, delta_y, gesture, began, None, |_| {})
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wheel_with_commit(
        &mut self,
        id: EngineViewId,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        gesture: bool,
        began: bool,
        step: Option<WheelStep>,
        publish: impl FnOnce(&mut Self),
    ) -> Result<bool, EngineError> {
        // The frame log: the input the next frame answers.
        let _input_scope = frame_log::note_wheel(delta_x, delta_y, gesture, began);
        // A gesture that begins starts a new scroll sequence: whatever the
        // last one held (its scroller, its first wheel's fate) is let go,
        // however soon this follows it (R1 on #1121).
        if began {
            if let Some(view) = self.views.get_mut(&id) {
                view.wheel_gesture = None;
            }
        }
        // The page hears the wheel when it has a listener for one
        // (`DomBindings::wants_wheel`); a page with none runs no script
        // here. A listener that is not passive hears it first and may
        // cancel it, and then nothing scrolls. Passive ones hear it after
        // the scroll, at whatever is then under the pointer (WHL1; Chrome
        // for Testing 148). An open `<select>` drop-down keeps the wheel.
        let (listening, blocking) = if self.select_popup_open(id) {
            (false, false)
        } else {
            self.views
                .get(&id)
                .and_then(|v| v.live_bindings())
                .map_or((false, false), |bindings| (bindings.wants_wheel(), bindings.wheel_blocking()))
        };
        // The window already showed this step. Use the absolute position
        // even if the page was blocked longer than the gesture hold time.
        if let Some(request) = step.filter(WheelStep::moved) {
            let current = self.page_commits.get(&id).is_some_and(|frame| request.current(frame));
            let changed = if current && !self.select_popup_open(id) {
                let changed = self.scroll_view_with_commit(id, delta_x, delta_y, step, publish)?;
                if let Some(view) = self.views.get_mut(&id) {
                    view.wheel_gesture = Some(WheelGesture {
                        target: WheelTarget::Window, last: std::time::Instant::now(), rest: (0.0, 0.0), gesture,
                    });
                }
                changed
            } else {
                // A script scroll superseded positions still in the queue.
                false
            };
            if listening {
                self.fire_wheel(id, x, y, delta_x, delta_y, false);
            }
            return Ok(changed);
        }
        if !listening {
            return self.scroll_by_wheel(id, x, y, delta_x, delta_y, gesture, step, publish);
        }
        // WHL3: only the first wheel of a scroll sequence can be cancelled
        // (Chrome): a later step of a gesture whose first step was not
        // cancelled (it scrolled, so the gesture is held) goes after the
        // scroll. A wheel on its own (a mouse's) is always a first.
        let continues = gesture
            && self.views.get(&id).and_then(|v| v.wheel_gesture).is_some_and(|g| {
                g.gesture && g.last.elapsed() < WHEEL_GESTURE_HOLD
            });
        // With no listener that can cancel, the path is not walked.
        let cancelable = blocking
            && !continues
            && self.wheel_target(id, x, y).is_some_and(|target| {
                self.run_listeners(id, target, "wheel", false, |bindings| bindings.wheel_blocks(target))
            });
        if cancelable && !self.fire_wheel(id, x, y, delta_x, delta_y, true) {
            return Ok(false);
        }
        let changed = self.scroll_by_wheel(id, x, y, delta_x, delta_y, gesture, step, publish)?;
        if !cancelable {
            self.fire_wheel(id, x, y, delta_x, delta_y, false);
        }
        Ok(changed)
    }

    /// `scroll_at` without the page's `wheel` event.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn scroll_by_wheel(
        &mut self,
        id: EngineViewId,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        gesture: bool,
        step: Option<WheelStep>,
        publish: impl FnOnce(&mut Self),
    ) -> Result<bool, EngineError> {
        // An open `<select>` drop-down takes the wheel.
        if let Some(moved) = self.select_popup_wheel(id, x, y, delta_y) {
            return Ok(moved);
        }
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        let recent = view.wheel_gesture.filter(|g| g.last.elapsed() < WHEEL_GESTURE_HOLD);
        // Only a step of a gesture stays on what the step before it moved.
        let held = recent.filter(|g| gesture && g.gesture);
        let held_target = held
            .map(|g| g.target)
            .filter(|&target| Self::wheel_moves(view, target, delta_x, delta_y));
        let target = held_target.unwrap_or_else(|| Self::wheel_target_at(view, x, y, delta_x, delta_y));
        let rest = recent.filter(|g| g.target == target).map_or((0.0, 0.0), |g| g.rest);
        let (changed, rest) = match target {
            WheelTarget::Window => (self.scroll_view_with_commit(id, delta_x, delta_y, step, publish)?, (0.0, 0.0)),
            WheelTarget::Element(node) => self.wheel_element(id, node, delta_x, delta_y, rest)?,
        };
        if let Some(view) = self.views.get_mut(&id) {
            view.wheel_gesture = Some(WheelGesture { target, last: std::time::Instant::now(), rest, gesture });
        }
        Ok(changed)
    }

    /// The element under a viewport point (raw NodeId), for a `wheel`.
    pub(crate) fn wheel_target(&self, id: EngineViewId, x: f32, y: f32) -> Option<usize> {
        let view = self.views.get(&id)?;
        let raw = Self::hit_at(view, x, y)?.node_id?;
        let doc = view.document.as_ref()?;
        let mut node = doc.get_node(rustkit_dom::NodeId::new(raw))?;
        while !node.is_element() {
            node = node.parent()?;
        }
        Some(node.id.raw())
    }

    /// Dispatch `wheel` at the element under a viewport point, with the
    /// engine's scroll deltas as DOM ones (down and right are positive).
    /// Returns false when a listener cancelled it.
    pub(crate) fn fire_wheel(&mut self, id: EngineViewId, x: f32, y: f32, delta_x: f32, delta_y: f32, cancelable: bool) -> bool {
        let Some(target) = self.wheel_target(id, x, y) else {
            return true;
        };
        let (offset_x, offset_y) = self
            .views
            .get(&id)
            .and_then(|view| Self::hit_at(view, x, y))
            .map_or((0.0, 0.0), |hit| (hit.local_x as f64, hit.local_y as f64));
        let data = rustkit_bindings::MouseEventBindingData {
            client_x: x as f64,
            client_y: y as f64,
            screen_x: x as f64,
            screen_y: y as f64,
            offset_x,
            offset_y,
            ..Default::default()
        };
        let not_cancelled = self.run_listeners(id, target, "wheel", true, |bindings| {
            bindings.fire_wheel_event(target, &data, delta_x as f64, -(delta_y as f64), cancelable)
        });
        if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
            debug!(?id, error = %e, "relayout after wheel event failed");
        }
        not_cancelled
    }

    /// What a new wheel over a point moves: the innermost scroller under the
    /// point that can take it, else the window.
    pub(crate) fn wheel_target_at(view: &ViewState, x: f32, y: f32, delta_x: f32, delta_y: f32) -> WheelTarget {
        let Some(hit) = Self::hit_at(view, x, y) else {
            return WheelTarget::Window;
        };
        hit.scrollers
            .iter()
            .map(|&node| WheelTarget::Element(node))
            .find(|&target| Self::wheel_moves(view, target, delta_x, delta_y))
            .unwrap_or(WheelTarget::Window)
    }

    /// Whether a wheel of this delta moves the target on at least one axis.
    /// A box that is gone from the layout moves on none.
    pub(crate) fn wheel_moves(view: &ViewState, target: WheelTarget, delta_x: f32, delta_y: f32) -> bool {
        let (across, down, (max_x, max_y), (at_x, at_y)) = match target {
            WheelTarget::Window => (true, true, view.max_scroll_offset, view.scroll_offset),
            WheelTarget::Element(node) => {
                let Some(b) = view.layout.as_deref().and_then(|layout| box_of_node(layout, node)) else {
                    return false;
                };
                let (across, down) = b.wheel_axes();
                (across, down, b.element_scroll_max(), b.element_scroll.get())
            }
        };
        // Same signs as `scroll_view` and `wheel_element`.
        let moves_x = across && ((delta_x > 0.0 && at_x < max_x) || (delta_x < 0.0 && at_x > 0.0));
        let moves_y = down && ((delta_y < 0.0 && at_y < max_y) || (delta_y > 0.0 && at_y > 0.0));
        moves_x || moves_y
    }

    /// Move a scroller by a wheel, in whole pixels, and paint it. `rest` is
    /// what the last step left over; returns what this one does.
    pub(crate) fn wheel_element(
        &mut self,
        id: EngineViewId,
        node: usize,
        delta_x: f32,
        delta_y: f32,
        rest: (f32, f32),
    ) -> Result<(bool, (f32, f32)), EngineError> {
        let _hold = wgate::hold("scroll");
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        let Some(b) = view.layout.as_deref().and_then(|layout| box_of_node(layout, node)) else {
            return Ok((false, (0.0, 0.0)));
        };
        let (across, down) = b.wheel_axes();
        let (max_x, max_y) = b.element_scroll_max();
        let old = b.element_scroll.get();
        // Same signs as `scroll_view`.
        let exact = (
            if across { (old.0 + rest.0 + delta_x).clamp(0.0, max_x) } else { old.0 },
            if down { (old.1 + rest.1 - delta_y).clamp(0.0, max_y) } else { old.1 },
        );
        let new = (exact.0.round(), exact.1.round());
        let rest = (exact.0 - new.0, exact.1 - new.1);
        if new == old {
            return Ok((false, rest));
        }
        self.store_element_scroll(id, node, new)?;
        Ok((true, rest))
    }

    /// Store a scroller's new offset (already clamped and whole) and paint
    /// it; then the page hears it. As `scroll_view`: the frame first.
    pub(crate) fn store_element_scroll(&mut self, id: EngineViewId, node: usize, new: (f32, f32)) -> Result<(), EngineError> {
        {
            let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
            let mut scrolls = view.lay.element_scrolls.borrow_mut();
            scrolls.offsets.insert(node, new);
            scrolls.generation += 1;
        }
        self.relist_after_element_scroll(id, ListBuild::ElementScroll);
        if let Err(e) = self.render(id) {
            debug!(?id, ?e, "Render at the new element scroll failed; the next wake draws it");
        }
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
            bindings.notify_element_scrolled(node);
        }
        self.flush_script_dom_writes(id, Some(RelayoutCause::Scroll))?;
        Ok(())
    }

    /// CH2.E7: where the window or a scroller is scrolled to now.
    pub(crate) fn scroll_of(view: &ViewState, target: WheelTarget) -> Option<(f32, f32)> {
        match target {
            WheelTarget::Window => Some(view.scroll_offset),
            WheelTarget::Element(node) => {
                Some(box_of_node(view.layout.as_deref()?, node)?.element_scroll.get())
            }
        }
    }

    /// CH2.E7: scroll the window or a scroller to `to` (clamped, whole
    /// pixels), as a scrollbar does. True when it moved.
    pub(crate) fn scroll_target_to(&mut self, id: EngineViewId, target: WheelTarget, to: (f32, f32)) -> Result<bool, EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        match target {
            WheelTarget::Window => {
                let at = view.scroll_offset;
                // `scroll_view` takes y the other way round.
                self.scroll_view(id, to.0 - at.0, at.1 - to.1)
            }
            WheelTarget::Element(node) => {
                let Some(b) = view.layout.as_deref().and_then(|layout| box_of_node(layout, node)) else {
                    return Ok(false);
                };
                let (max_x, max_y) = b.element_scroll_max();
                let new = (to.0.clamp(0.0, max_x).round(), to.1.clamp(0.0, max_y).round());
                if new == b.element_scroll.get() {
                    return Ok(false);
                }
                self.store_element_scroll(id, node, new)?;
                Ok(true)
            }
        }
    }

    /// CH2.E7: the styled scrollbar part under a VIEWPORT point, and what
    /// it scrolls: the viewport's bar first, then the scrollers under the
    /// point, innermost first. Each scroller's bars are in its own layout
    /// coordinates, which the scrollers around it have moved.
    pub(crate) fn scrollbar_spot_at(view: &ViewState, x: f32, y: f32) -> Option<(WheelTarget, ScrollbarSpot)> {
        let layout = view.layout.as_deref()?;
        let laid = view.laid_with.as_ref().map_or((0, 0), |w| w.size);
        for bar in root_scrollbar_bars(layout, laid, view.scroll_offset, view.max_scroll_offset) {
            if let Some(spot) = spot_on_bar(bar, x, y) {
                return Some((WheelTarget::Window, spot));
            }
        }
        let hit = Self::hit_at(view, x, y)?;
        let page = Self::layout_point(view, Some(&hit), x, y);
        for (i, &node) in hit.scrollers.iter().enumerate() {
            let Some(b) = box_of_node(layout, node) else {
                continue;
            };
            let around = hit.scrollers[i + 1..]
                .iter()
                .filter_map(|&n| box_of_node(layout, n))
                .fold((0.0, 0.0), |at, s| {
                    let o = s.element_scroll.get();
                    (at.0 + o.0, at.1 + o.1)
                });
            let local = (page.0 + around.0, page.1 + around.1);
            for bar in b.scrollbar_bars() {
                if let Some(spot) = spot_on_bar(bar, local.0, local.1) {
                    return Some((WheelTarget::Element(node), spot));
                }
            }
        }
        None
    }

    /// CH2.E7: a primary press on a styled scrollbar. On the thumb it
    /// starts a drag; on the track it pages toward the point, 7/8 of what
    /// is visible (Chrome; the press does not repeat while held here).
    pub(crate) fn press_scrollbar(&mut self, id: EngineViewId, x: f32, y: f32) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        view.scrollbar_pressed = None;
        let Some((target, spot)) = Self::scrollbar_spot_at(view, x, y) else {
            return;
        };
        let Some(at) = Self::scroll_of(view, target) else {
            return;
        };
        view.scrollbar_pressed = match target {
            WheelTarget::Element(node) => Some(node),
            WheelTarget::Window => view.document.as_ref().and_then(|d| d.document_element()).map(|e| e.id.raw()),
        };
        match spot {
            ScrollbarSpot::Thumb(bar) => {
                let vertical = bar.orientation == rustkit_layout::ScrollbarOrientation::Vertical;
                if let Some(view) = self.views.get_mut(&id) {
                    view.scrollbar_drag = Some(ScrollbarDrag {
                        target,
                        vertical,
                        start_pointer: if vertical { y } else { x },
                        start_scroll: at,
                        scroll_per_px: bar.scroll_per_px,
                    });
                }
            }
            ScrollbarSpot::Track(bar, direction) => {
                let step = rustkit_layout::scroll::page_step(bar.visible) * direction;
                let to = match bar.orientation {
                    rustkit_layout::ScrollbarOrientation::Vertical => (at.0, at.1 + step),
                    rustkit_layout::ScrollbarOrientation::Horizontal => (at.0 + step, at.1),
                };
                if let Err(e) = self.scroll_target_to(id, target, to) {
                    debug!(?id, ?e, "Scrollbar track press failed");
                }
            }
        }
    }

    /// CH2.E7: the pointer moved: a drag in progress follows it, and the
    /// thumb under it takes its `:hover` part.
    pub(crate) fn scrollbar_pointer_moved(&mut self, id: EngineViewId, x: f32, y: f32) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        if let (Some(drag), true) = (view.scrollbar_drag, view.primary_button_down) {
            let travel = (if drag.vertical { y } else { x }) - drag.start_pointer;
            let by = travel * drag.scroll_per_px;
            let to = if drag.vertical {
                (drag.start_scroll.0, drag.start_scroll.1 + by)
            } else {
                (drag.start_scroll.0 + by, drag.start_scroll.1)
            };
            if let Err(e) = self.scroll_target_to(id, drag.target, to) {
                debug!(?id, ?e, "Scrollbar drag failed");
            }
        }
        let Some(view) = self.views.get(&id) else {
            return;
        };
        let over = match Self::scrollbar_spot_at(view, x, y) {
            Some((target, ScrollbarSpot::Thumb(_))) => Some(target),
            _ => None,
        };
        let over = view.scrollbar_drag.map(|d| d.target).or(over);
        if over == view.scrollbar_hover {
            return;
        }
        let cell_of = |target: WheelTarget| -> Option<&Cell<bool>> {
            let layout = view.layout.as_deref()?;
            match target {
                WheelTarget::Window => Some(&layout.scrollbar_thumb_hovered),
                WheelTarget::Element(node) => Some(&box_of_node(layout, node)?.scrollbar_thumb_hovered),
            }
        };
        if let Some(cell) = view.scrollbar_hover.and_then(cell_of) {
            cell.set(false);
        }
        if let Some(cell) = over.and_then(cell_of) {
            cell.set(true);
        }
        if let Some(view) = self.views.get_mut(&id) {
            view.scrollbar_hover = over;
        }
        self.relist_after_element_scroll(id, ListBuild::Scrollbar);
        if let Err(e) = self.render(id) {
            debug!(?id, ?e, "Render of the thumb's hover failed; the next wake draws it");
        }
    }

    /// Hit-test a click in VIEWPORT coordinates and return the link URL it
    /// resolves to, if any.
    ///
    /// The click point is translated into document coordinates by the
    /// current scroll offset (layout lives in document space; scroll is a
    /// render-time translate; see [`Self::hit_at`] for the fixed boxes it
    /// does not move), then the nearest `<a href>` ancestor's raw
    /// href is resolved against the view's URL. Returns `None` for clicks
    /// that hit no link — including `javascript:` links, which are dropped
    /// at layout time.
    pub fn link_at_point(
        &self,
        id: EngineViewId,
        viewport_x: f32,
        viewport_y: f32,
    ) -> Option<String> {
        let view = self.views.get(&id)?;
        let hit = Self::hit_at(view, viewport_x, viewport_y)?;
        let href = hit.link_href?;
        // Against the document base URL: a `<base href>` counts (NAV-FORMS).
        match view.base_url().as_ref() {
            Some(base) => base.join(&href).ok().map(|u| u.to_string()),
            // No base (e.g. loaded HTML with no URL): only absolute hrefs
            // can navigate.
            None => Url::parse(&href).ok().map(|u| u.to_string()),
        }
    }

    /// Hit-test a click in VIEWPORT coordinates and focus the element under
    /// it if that element is focusable (a form control today).
    ///
    /// Returns the tag name of the newly focused element, or `None` when the
    /// click landed on nothing focusable — in which case focus is CLEARED,
    /// matching the behavior of clicking a page's background. The page's
    /// focus moves with it (`document.activeElement`, `change`, `blur`,
    /// `focus`).
    pub fn focus_at_point(
        &mut self,
        id: EngineViewId,
        viewport_x: f32,
        viewport_y: f32,
    ) -> Option<String> {
        let _hold = wgate::hold("focus");
        self.focus_point(id, viewport_x, viewport_y, PointFocus::Click)
    }

    /// Move the focus for a press, a release or a whole click at VIEWPORT
    /// coordinates (see [`PointFocus`]). Returns the tag of the focused
    /// control afterwards.
    pub(crate) fn focus_point(
        &mut self,
        id: EngineViewId,
        viewport_x: f32,
        viewport_y: f32,
        why: PointFocus,
    ) -> Option<String> {
        let hit_node = Self::hit_at(self.views.get(&id)?, viewport_x, viewport_y).and_then(|h| h.node_id);

        // Resolve focusability against the DOM, not the layout box: a
        // FormControl box type would miss `contenteditable` and tabindex
        // later, and the tag name is what callers want reported.
        let (control, labeled, pointed) = hit_node
            .and_then(|raw| {
                let view = self.views.get(&id)?;
                let doc = view.document.as_ref()?;
                let node = doc.get_node(rustkit_dom::NodeId::new(raw))?;
                // A contenteditable host takes the focus like a control.
                let control = Self::form_control(&node).or_else(|| Self::editing_host_of(&node));
                // A click on a label is a click for the control it labels.
                let labeled = match control {
                    Some(_) => None,
                    None => Self::labeled_control(doc, &node).as_ref().and_then(Self::form_control),
                };
                // CH2.E22: the page's focus also goes to a focusable
                // element that takes no keys (a button, a link), as the
                // oracle's Chrome focuses a clicked button.
                Some((control, labeled, Self::pointer_focus_target(&node)))
            })
            .unwrap_or((None, None, None));
        let focusable = match why {
            PointFocus::Press => control,
            PointFocus::Click => control.or(labeled),
            // Only a label has anything left to do at the release.
            PointFocus::Label => match labeled {
                Some(labeled) => Some(labeled),
                None => return self.focused_tag(id),
            },
        };

        self.set_focus(id, focusable.clone());
        let target = match focusable.as_ref() {
            Some((raw, _)) => Some(*raw),
            None if matches!(why, PointFocus::Label) => None,
            None => pointed,
        };
        // The pointer moved the focus: script's next focus shows the ring
        // only on a control that takes typed text (CH2.E22).
        if target.is_some() {
            if let Some(view) = self.views.get_mut(&id) {
                view.focus_by_pointer = true;
            }
        }
        // The page's focus follows, and has the last word: it refuses a
        // disabled control, and a `focus` or `blur` listener may move the
        // focus again.
        let told = self.views.get(&id).and_then(|v| v.live_bindings()).map(|bindings| {
            if let Err(e) = bindings.set_focus(target) {
                debug!(?id, error = %e, "focus listener threw");
            }
        });
        if told.is_some() {
            if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::HoverOrFocus)) {
                debug!(?id, error = %e, "relayout after focus events failed");
            }
        } else {
            self.note_page_focus(id, target);
        }
        self.focused_tag(id)
    }

    /// `node` as a control that takes the engine's focus: its raw NodeId
    /// and tag.
    pub(crate) fn form_control(node: &Rc<Node>) -> Option<(usize, String)> {
        match &node.node_type {
            NodeType::Element { tag_name, .. } => {
                let tag = tag_name.to_lowercase();
                matches!(tag.as_str(), "input" | "textarea" | "select").then_some((node.id.raw(), tag))
            }
            _ => None,
        }
    }

    /// The control labeled by the `<label>` that `node` is in (HTML
    /// §4.10.4): the element its `for` names, else the label's first
    /// field in tree order. `None` outside a label, and for a click on a
    /// link or a button inside one (that click is theirs).
    pub(crate) fn labeled_control(doc: &Document, node: &Rc<Node>) -> Option<Rc<Node>> {
        let mut cur = node.clone();
        let label = loop {
            if let NodeType::Element { tag_name, .. } = &cur.node_type {
                match tag_name.to_lowercase().as_str() {
                    "label" => break cur,
                    "a" | "button" => return None,
                    _ => {}
                }
            }
            cur = cur.parent()?;
        };
        if let Some(target) = label.get_attribute("for") {
            return doc.get_element_by_id(target);
        }
        fn first_field(node: &Rc<Node>) -> Option<Rc<Node>> {
            node.children().into_iter().find_map(|child| {
                let hidden = child.get_attribute("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
                match Engine::form_control(&child) {
                    Some(_) if !hidden => Some(child),
                    _ => first_field(&child),
                }
            })
        }
        first_field(&label)
    }

    /// The tag of the focused form control, if one is focused.
    pub(crate) fn focused_tag(&self, id: EngineViewId) -> Option<String> {
        let view = self.views.get(&id)?;
        let node = view.document.as_ref()?.get_node(view.lay.focused_node.get()?)?;
        match &node.node_type {
            NodeType::Element { tag_name, .. } => Some(tag_name.to_lowercase()),
            _ => None,
        }
    }

    /// Follow the page's focus when it moved (script's `focus()`/`blur()`,
    /// or the page's answer to a click): a form control it focused takes
    /// the keys; anything else leaves the engine with nothing focused.
    /// Returns true when the engine's focus changed.
    pub(crate) fn follow_script_focus(&mut self, id: EngineViewId) -> bool {
        let Some(moved) = self
            .views
            .get(&id)
            .and_then(|v| v.live_bindings())
            .and_then(|b| b.take_focus_move())
        else {
            return false;
        };
        let control = moved.and_then(|raw| {
            let doc = self.views.get(&id)?.document.as_ref()?;
            let node = doc.get_node(rustkit_dom::NodeId::new(raw))?;
            match &node.node_type {
                NodeType::Element { tag_name, .. } => {
                    let tag = tag_name.to_lowercase();
                    if matches!(tag.as_str(), "input" | "textarea" | "select") {
                        Some((raw, tag))
                    } else {
                        Self::editing_host_of(&node).filter(|(host, _)| *host == raw)
                    }
                }
                _ => None,
            }
        });
        let before = self.views.get(&id).and_then(|v| v.lay.focused_node.get());
        self.set_focus(id, control);
        // The cascade follows the page's focus, a button's too (CH2.E22).
        let restyles = self.note_page_focus(id, moved);
        restyles || before != self.views.get(&id).and_then(|v| v.lay.focused_node.get())
    }

    /// Make a form control (raw NodeId and tag) the focused node, or
    /// nothing.
    pub(crate) fn set_focus(&mut self, id: EngineViewId, focusable: Option<(usize, String)>) {
        // Seed edit state from the element's authored value the FIRST time it
        // is focused. Re-focusing must not reset what the user has typed, so
        // the seed is guarded by the entry being absent.
        if let Some((raw, ref tag)) = focusable {
            let already_seeded = self
                .views
                .get(&id)
                .map(|v| v.lay.edit_states.borrow().contains_key(&raw))
                .unwrap_or(false);
            if matches!(tag.as_str(), "input" | "textarea") && !already_seeded {
                let seed = self
                    .views
                    .get(&id)
                    .and_then(|v| v.document.as_ref())
                    .and_then(|d| d.get_node(rustkit_dom::NodeId::new(raw)))
                    .map(|node| match &node.node_type {
                        NodeType::Element { attributes, .. } => {
                            if tag == "textarea" {
                                node.text_content()
                            } else {
                                attributes.get("value").cloned().unwrap_or_default()
                            }
                        }
                        _ => String::new(),
                    })
                    .unwrap_or_default();
                let state = rustkit_dom::forms::TextEditState::with_value(seed);
                state.move_to_end(false);
                // Paste and copy rules (input type, maxlength, readonly).
                if let Some(node) = self
                    .views
                    .get(&id)
                    .and_then(|v| v.document.as_ref())
                    .and_then(|d| d.get_node(rustkit_dom::NodeId::new(raw)))
                {
                    state.sync_attributes(&node);
                }
                if let Some(v) = self.views.get_mut(&id) {
                    v.lay.edit_states.borrow_mut().insert(raw, state);
                }
            }
        }

        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        match focusable {
            Some((raw, tag)) => {
                view.lay.focused_node.set(Some(rustkit_dom::NodeId::new(raw)));
                debug!(?id, %tag, "Focused element");
            }
            None => view.lay.focused_node.set(None),
        }
    }

    /// Deliver a primary-button press at VIEWPORT coordinates to the page:
    /// `pointerdown` then `mousedown` at the element under the point (no
    /// `mousedown` when a listener cancelled the `pointerdown`, or the
    /// point is on a disabled form control), then the
    /// press's default action: the focus moves to the control under the
    /// point, or away from the focused one (UI Events §3.4.5.1). A
    /// listener that cancels either event keeps the focus where it is.
    /// Returns false when a listener cancelled the `mousedown`.
    pub fn mouse_down_at_point(&mut self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> bool {
        self.mouse_down_with(id, viewport_x, viewport_y, 1, false)
    }

    /// [`Self::mouse_down_at_point`] for the `clicks`-th press of a
    /// multi-click (2 selects a word, 3 a paragraph) and with Shift held
    /// (the selection extends to the point). The press's default action
    /// moves the selection after the focus (`selection.rs`).
    pub fn mouse_down_with(
        &mut self,
        id: EngineViewId,
        viewport_x: f32,
        viewport_y: f32,
        clicks: u32,
        shift: bool,
    ) -> bool {
        let _hold = wgate::hold("press");
        // An open `<select>` drop-down takes the press.
        if let Some(took) = self.select_popup_press(id, viewport_x, viewport_y) {
            return took;
        }
        if let Some(view) = self.views.get_mut(&id) {
            view.press_clicks = clicks;
            view.event_clicks = clicks;
        }
        self.press_scrollbar(id, viewport_x, viewport_y);
        let on_scrollbar = self.views.get(&id).and_then(|v| v.scrollbar_pressed);
        let target = on_scrollbar.or_else(|| self.element_at_point(id, viewport_x, viewport_y));
        if let Some(view) = self.views.get_mut(&id) {
            view.primary_button_down = true;
            view.press_target = target;
        }
        // `:active` from here to the release, wherever the pointer goes.
        let pressed = target.map_or_else(Vec::new, |target| self.element_chain(id, target));
        if let Some(view) = self.views.get_mut(&id) {
            let changed = Self::in_one_chain(&view.lay.active_chain.borrow(), &pressed);
            view.pointer_restyle |= Self::chain_change_restyles(view, |reads| &reads.active, &changed);
            *view.lay.active_chain.borrow_mut() = pressed;
        }
        let suppressed = !self.dispatch_mouse_at_point(id, "pointerdown", viewport_x, viewport_y);
        if let Some(view) = self.views.get_mut(&id) {
            view.compat_mouse_suppressed = suppressed;
        }
        // A disabled form control hears the pointer events and no mouse
        // event (the oracle's Chrome; tools/parity_oracle/disabled_press_log.mjs).
        let not_cancelled = suppressed
            || self.disabled_control_at_point(id, viewport_x, viewport_y)
            || self.dispatch_mouse_at_point(id, "mousedown", viewport_x, viewport_y);
        // A press on a scrollbar moves no focus.
        if !suppressed && not_cancelled && on_scrollbar.is_none() {
            let before = self.press_focus_marks(id);
            self.focus_point(id, viewport_x, viewport_y, PointFocus::Press);
            let after = self.press_focus_marks(id);
            // A press that focused a text control whose focus handler set
            // its selection (`select()`) keeps that selection, as the
            // oracle's Chrome does (CH2.E12); otherwise the press places
            // the caret.
            let focus_handler_selected = after.0 != before.0 && after.1 != before.1 && after.0.is_some();
            if focus_handler_selected {
                if let Some(view) = self.views.get_mut(&id) {
                    view.select_drag = None;
                }
                self.relayout_after_press_focus(id);
            } else {
                self.press_selects(id, viewport_x, viewport_y, clicks, shift);
            }
            // A press on a drop-down `<select>` opens it, as Chrome's
            // does (a cancelled `mousedown` keeps it shut).
            self.open_select_popup_at_press(id, viewport_x, viewport_y);
        }
        // A press the page let through on a draggable element may become
        // a drag (drag_drop.rs).
        self.note_drag_candidate(id, target, !suppressed && not_cancelled, viewport_x, viewport_y);
        if let Some(view) = self.views.get_mut(&id) {
            view.press_settled_focus = true;
        }
        self.settle_pointer_restyle(id);
        not_cancelled
    }

    /// Deliver a pointer move to VIEWPORT coordinates. When the element
    /// under the pointer changed, the page first hears that: `pointerout`
    /// and `pointerleave` where it was, `pointerover` and `pointerenter`
    /// where it is, then the same four as mouse events; the leave and
    /// enter events go to each element left (innermost first) or entered
    /// (outermost first) and do not bubble. Then `pointermove` and
    /// `mousemove` at the element under the pointer. Whatever the
    /// listeners wrote to the DOM is laid out before this returns.
    pub fn mouse_move_at_point(&mut self, id: EngineViewId, viewport_x: f32, viewport_y: f32) {
        let _hold = wgate::hold("move");
        // A drag's moves are drag events only (drag_drop.rs).
        if self.drag_move(id, viewport_x, viewport_y) {
            return;
        }
        // An open `<select>` drop-down takes the pointer.
        if self.select_popup_move(id, viewport_x, viewport_y) {
            return;
        }
        self.scrollbar_pointer_moved(id, viewport_x, viewport_y);
        self.pointer_moved(id, viewport_x, viewport_y, true, false);
        // With the button held, the selection the press started follows.
        self.drag_selects(id, viewport_x, viewport_y);
    }

    /// The pointer left the view: the page hears the out and leave events
    /// of everything it was over, with no `relatedTarget`, at the point it
    /// was last seen.
    pub fn mouse_leave(&mut self, id: EngineViewId) {
        let _hold = wgate::hold("leave");
        self.drag_left_view(id);
        let last = self.views.get(&id).and_then(|view| view.pointer_at);
        if let Some((x, y)) = last {
            self.pointer_moved(id, x, y, false, false);
        }
        if let Some(view) = self.views.get_mut(&id) {
            view.pointer_at = None;
        }
    }

    /// A secondary-button press at VIEWPORT coordinates (CH2.E4), as
    /// Chromium on macOS delivers it: `pointerdown`, `mousedown` (no
    /// `mousedown` when the `pointerdown` was cancelled), then
    /// `contextmenu`, all with `button` 2 and `buttons` 2. The press moves
    /// the focus as a primary one does. When no listener cancelled the
    /// `contextmenu` its default action runs (macOS: the word under the
    /// point is selected, unless a selection is already there) and this
    /// returns true: the browser shows its context menu. The primary
    /// button's state (drag, `:active`, selection drag) is not touched.
    pub fn context_menu_at_point(&mut self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> bool {
        let _hold = wgate::hold("press");
        if !self.views.contains_key(&id) {
            return false;
        }
        if let Some(view) = self.views.get_mut(&id) {
            view.event_clicks = 1;
        }
        let pointer_ok = self.dispatch_mouse_button(id, "pointerdown", viewport_x, viewport_y, 2, 2);
        let mouse_ok = pointer_ok
            && (self.disabled_control_at_point(id, viewport_x, viewport_y)
                || self.dispatch_mouse_button(id, "mousedown", viewport_x, viewport_y, 2, 2));
        if pointer_ok && mouse_ok {
            self.focus_point(id, viewport_x, viewport_y, PointFocus::Press);
        }
        let shown = self.dispatch_mouse_button(id, "contextmenu", viewport_x, viewport_y, 2, 2);
        if shown && !self.has_ranged_selection(id) {
            self.press_selects(id, viewport_x, viewport_y, 2, false);
            if let Some(view) = self.views.get_mut(&id) {
                view.select_drag = None;
            }
        }
        self.settle_pointer_restyle(id);
        shown
    }

    /// The release of a secondary-button press the browser's menu did not
    /// take (the page cancelled `contextmenu`): `pointerup`, `mouseup`,
    /// `auxclick`, `button` 2 (Chromium 143).
    pub fn context_menu_release(&mut self, id: EngineViewId, viewport_x: f32, viewport_y: f32) {
        let _hold = wgate::hold("click");
        if let Some(view) = self.views.get_mut(&id) {
            view.event_clicks = 1;
        }
        let pointer_ok = self.dispatch_mouse_button(id, "pointerup", viewport_x, viewport_y, 2, 0);
        if !self.disabled_control_at_point(id, viewport_x, viewport_y) {
            if pointer_ok {
                self.dispatch_mouse_button(id, "mouseup", viewport_x, viewport_y, 2, 0);
            }
            self.dispatch_mouse_button(id, "auxclick", viewport_x, viewport_y, 2, 0);
        }
        self.settle_pointer_restyle(id);
    }

    /// Whether the document selection, or the focused field's, spans text.
    pub(crate) fn has_ranged_selection(&self, id: EngineViewId) -> bool {
        let Some(view) = self.views.get(&id) else {
            return false;
        };
        let doc = view.doc_selection.as_ref().is_some_and(|sel| sel.anchor != sel.focus);
        let field = self.focused_text_control(id).is_some_and(|raw| {
            view.lay.edit_states.borrow().get(&raw).is_some_and(|state| {
                let sel = state.selection().normalize();
                sel.start != sel.end
            })
        });
        doc || field
    }

    /// What the window shows for the pointer (CH2.E4): the used cursor of
    /// the box under it and the nearest `title`. `None` when the pointer is
    /// not over the view.
    pub fn hover_feedback(&self, id: EngineViewId) -> Option<HoverFeedback> {
        let view = self.views.get(&id)?;
        let (x, y) = view.pointer_at?;
        let hit = Self::hit_at(view, x, y)?;
        let cursor = match hit.cursor {
            rustkit_css::Cursor::Auto => match &hit.box_type {
                BoxType::Text(_) => "text",
                BoxType::FormControl(
                    rustkit_layout::FormControlType::TextInput { .. }
                    | rustkit_layout::FormControlType::TextArea { .. },
                ) => "text",
                _ => "default",
            },
            other => other.as_str(),
        };
        // HTML §3.2.6.1: the nearest element with a `title`; an empty one
        // stops the search and shows nothing.
        let mut title = None;
        let mut node = hit.node_id.and_then(|raw| view.document.as_ref()?.get_node(rustkit_dom::NodeId::new(raw)));
        while let Some(n) = node {
            if let NodeType::Element { attributes, .. } = &n.node_type {
                if let Some(t) = attributes.get("title") {
                    title = (!t.is_empty()).then(|| t.clone());
                    break;
                }
            }
            node = n.parent();
        }
        Some(HoverFeedback { cursor, title })
    }

    /// [`Self::hover_feedback`] when it differs from what the window was
    /// last told (and record it as told). `Some(None)`: the pointer left.
    pub fn take_hover_change(&mut self, id: EngineViewId) -> Option<Option<HoverFeedback>> {
        let now = self.hover_feedback(id);
        let view = self.views.get_mut(&id)?;
        if view.hover_reported == now {
            return None;
        }
        view.hover_reported = now.clone();
        Some(now)
    }

    /// The pointer is at VIEWPORT coordinates, inside the view or (`inside`
    /// false) just gone from it. `still`: it did not move, the boxes under
    /// it did (`Self::update_hover_after_layout`): the boundary events of
    /// a move when the element under it changed, and no move events.
    pub(crate) fn pointer_moved(&mut self, id: EngineViewId, viewport_x: f32, viewport_y: f32, inside: bool, still: bool) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        let movement = view
            .pointer_at
            .map_or((0.0, 0.0), |(x, y)| (viewport_x - x, viewport_y - y));
        view.pointer_at = Some((viewport_x, viewport_y));
        view.hover_hit_at = Some((view.frame_generation, view.scroll_offset));
        let buttons = u16::from(view.primary_button_down);
        // The compatibility `mousemove` of a press whose `pointerdown` was
        // cancelled is not fired; the boundary events always are (Pointer
        // Events §11.3).
        let mousemove = !(view.primary_button_down && view.compat_mouse_suppressed);
        // An element and the elements above it, innermost first.
        let chain = |raw: Option<usize>| -> Vec<usize> {
            let mut chain = Vec::new();
            let mut node = raw.and_then(|raw| view.document.as_ref()?.get_node(rustkit_dom::NodeId::new(raw)));
            while let Some(n) = node {
                if n.is_element() {
                    chain.push(n.id.raw());
                }
                node = n.parent();
            }
            chain
        };
        let hit = if inside { Self::hit_at(view, viewport_x, viewport_y) } else { None };
        // The pointer in the coordinates of the boxes under it.
        let (doc_x, doc_y) = Self::layout_point(view, hit.as_ref(), viewport_x, viewport_y);
        let now = chain(hit.and_then(|hit| hit.node_id));
        let before = chain(view.hovered_node);
        let (over, out) = (now.first().copied(), before.first().copied());
        if still && over == out {
            return;
        }
        view.hovered_node = over;
        // `:hover` follows the pointer: when a sheet names it, the page is
        // restyled once the listeners below have run.
        if over != out {
            let changed = Self::in_one_chain(&before, &now);
            view.pointer_restyle |= Self::chain_change_restyles(view, |reads| &reads.hover, &changed);
            *view.lay.hover_chain.borrow_mut() = now.clone();
        }
        // During a drag the page hears drag events, not these
        // (drag_drop.rs); `:hover` above still follows the pointer.
        if view.drag.dragging() {
            self.settle_pointer_restyle(id);
            return;
        }

        // (target, type, relatedTarget)
        let mut events: Vec<(usize, &str, Option<usize>)> = Vec::new();
        if over != out {
            let left: Vec<usize> = before.iter().copied().filter(|n| !now.contains(n)).collect();
            let entered: Vec<usize> = now.iter().rev().copied().filter(|n| !before.contains(n)).collect();
            for [out_type, leave_type, over_type, enter_type] in [
                ["pointerout", "pointerleave", "pointerover", "pointerenter"],
                ["mouseout", "mouseleave", "mouseover", "mouseenter"],
            ] {
                events.extend(out.map(|n| (n, out_type, over)));
                events.extend(left.iter().map(|n| (*n, leave_type, over)));
                events.extend(over.map(|n| (n, over_type, out)));
                events.extend(entered.iter().map(|n| (*n, enter_type, out)));
            }
        }
        if let Some(over) = over.filter(|_| !still) {
            events.push((over, "pointermove", None));
            if mousemove {
                events.push((over, "mousemove", None));
            }
        }
        if events.is_empty() {
            return;
        }
        for (target, event_type, related_target) in events {
            // `offsetX/Y` are from the target's own box, as it is now: an
            // earlier listener may have moved it.
            let origin = self
                .views
                .get(&id)
                .and_then(|v| Self::box_origin(v.layout.as_ref()?, target))
                .unwrap_or((0.0, 0.0));
            let moved = event_type.ends_with("move");
            let data = rustkit_bindings::MouseEventBindingData {
                client_x: viewport_x as f64,
                client_y: viewport_y as f64,
                screen_x: viewport_x as f64,
                screen_y: viewport_y as f64,
                offset_x: (doc_x - origin.0) as f64,
                offset_y: (doc_y - origin.1) as f64,
                button: if event_type.starts_with("pointer") { -1 } else { 0 },
                buttons,
                movement_x: if moved { movement.0 as f64 } else { 0.0 },
                movement_y: if moved { movement.1 as f64 } else { 0.0 },
                related_target,
                ..Default::default()
            };
            self.fire_mouse(id, target, event_type, &data);
        }
        if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::HoverOrFocus)) {
            debug!(?id, error = %e, "relayout after a mouse move failed");
        }
        self.settle_pointer_restyle(id);
    }

    /// The elements in exactly one of two chains: the ones a pointer change
    /// took `:hover` or `:active` from, or gave it to.
    pub(crate) fn in_one_chain(before: &[usize], now: &[usize]) -> Vec<usize> {
        let left = before.iter().filter(|n| !now.contains(n));
        let entered = now.iter().filter(|n| !before.contains(n));
        left.chain(entered).copied().collect()
    }

    /// Whether some rule of the view's sheets can match differently now
    /// that `changed` (raw NodeIds) gained or lost the pseudo-class `reads`
    /// picks. A restyle is a whole cascade and layout, so a move between
    /// two elements no `:hover` compound can match must not cost one.
    pub(crate) fn chain_change_restyles(
        view: &ViewState,
        reads: fn(&SelectorReads) -> &PointerReads,
        changed: &[usize],
    ) -> bool {
        let index = view.lay.rule_reads.borrow();
        let Some(reads) = index.as_ref().map(|index| reads(&index.reads)) else {
            return false;
        };
        if reads.anywhere {
            return !changed.is_empty();
        }
        changed.iter().any(|raw| !Self::pointer_changes(view, reads, *raw).is_empty())
    }

    /// The elements a rule can restyle from `raw` (raw NodeId) gaining or
    /// losing the pseudo-class `reads` is of, each with how many of its
    /// later siblings the rule reaches: the element itself
    /// ([`Self::change_reach`]) and, for a `:has()` whose argument reads it
    /// on a compound the element matches, every ancestor its subject
    /// compound matches (with the element itself, for a subject between it
    /// and the argument's subject: `:has(.a:hover .b)`).
    pub(crate) fn pointer_changes(view: &ViewState, reads: &PointerReads, raw: usize) -> Vec<(usize, usize)> {
        let mut changes: Vec<(usize, usize)> =
            Self::change_reach(view, reads, raw).map(|reach| (raw, reach)).into_iter().collect();
        if reads.has.is_empty() {
            return changes;
        }
        let Some(node) = view.document.as_ref().and_then(|d| d.get_node(rustkit_dom::NodeId::new(raw))) else {
            return changes;
        };
        let carried = |node: &Rc<Node>, compound: &AncestorCompound| {
            let NodeType::Element { tag_name, attributes, .. } = &node.node_type else {
                return false;
            };
            let classes = element_classes(attributes);
            compound.matches_carried(tag_name, &classes, attributes.get("id"), Some(attributes))
        };
        for has in &reads.has {
            if !has.inner.iter().any(|inner| carried(&node, inner)) {
                continue;
            }
            changes.push((raw, 0));
            let mut up = node.parent();
            while let Some(ancestor) = up {
                if carried(&ancestor, &has.subject) {
                    changes.push((ancestor.id.raw(), has.reach));
                }
                up = ancestor.parent();
            }
        }
        changes
    }

    /// How far a rule can restyle from the element `raw` (raw NodeId)
    /// gaining or losing the pseudo-class `reads` is of: `None` when no
    /// compound with it matches the element by tag, classes and id, else
    /// the most later siblings a matching rule reaches (0: the element and
    /// what is under it only).
    pub(crate) fn change_reach(view: &ViewState, reads: &PointerReads, raw: usize) -> Option<usize> {
        if reads.compounds.is_empty() {
            return None;
        }
        let document = view.document.as_ref()?;
        let Some(node) = document.get_node(rustkit_dom::NodeId::new(raw)) else {
            return Some(0);
        };
        let NodeType::Element { tag_name, attributes, .. } = &node.node_type else {
            return None;
        };
        let classes: Vec<String> = attributes
            .get("class")
            .map(|c| c.split_whitespace().map(|s| s.to_string()).collect())
            .unwrap_or_default();
        reads
            .compounds
            .iter()
            // With its attribute selectors (`[data-x]:hover`, LAT3): an
            // element without the attribute is not one the rule can match.
            .filter(|filed| filed.compound.matches_carried(tag_name, &classes, attributes.get("id"), Some(attributes)))
            .map(|filed| filed.reach)
            .max()
    }

    /// Restyle the view when the hovered or the pressed chain changed, a
    /// sheet reads it, and nothing has built the view since (a listener's
    /// write lays the page out with the new chains already).
    pub(crate) fn settle_pointer_restyle(&mut self, id: EngineViewId) {
        if self.views.get(&id).is_some_and(|view| view.pointer_restyle) {
            if let Err(e) = self.relayout(id) {
                debug!(?id, error = %e, "restyle after a pointer change failed");
            }
        }
    }

    /// Chromium's hover update after layout (CH2.E15): once a frame, when
    /// the boxes or the scroll moved since the pointer was last hit-tested
    /// and the pointer is still over the view, hit-test it again; when the
    /// element under it changed, `:hover` follows (a pointer restyle, the
    /// short path when it changes only paint) and the page hears the
    /// boundary events of a move, with no `pointermove`/`mousemove`
    /// (Chromium 143, `tools/parity_oracle/hover_after_layout_log.mjs`).
    /// Nothing else is done when the same element is under it.
    pub(crate) fn update_hover_after_layout(&mut self, id: EngineViewId) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        let Some((x, y)) = view.pointer_at else {
            return;
        };
        let frame = (view.frame_generation, view.scroll_offset);
        // A drag's pointer is the drag's (drag_drop.rs); an open drop-down
        // takes the pointer.
        if view.hover_hit_at == Some(frame) || view.drag.dragging() || view.layout.is_none() {
            return;
        }
        if self.select_popup_open(id) {
            return;
        }
        let _hold = wgate::hold("hover_after_layout");
        self.pointer_moved(id, x, y, true, true);
    }

    /// A node of the view's document, by raw NodeId.
    pub(crate) fn node(&self, id: EngineViewId, raw: usize) -> Option<Rc<Node>> {
        self.views.get(&id)?.document.as_ref()?.get_node(rustkit_dom::NodeId::new(raw))
    }

    /// The box under VIEWPORT coordinates in the page as the window shows
    /// it: scrolled, with its `position: fixed` boxes where they are drawn
    /// (`Renderer::set_scroll_offset`). Every pointer path asks here, so what is
    /// clicked is what is seen.
    pub(crate) fn hit_at(view: &ViewState, viewport_x: f32, viewport_y: f32) -> Option<rustkit_layout::HitTestResult> {
        let layout = view.layout.as_ref()?;
        layout.stamp_sticky_shifts(view.scroll_offset);
        let page_point = (viewport_x + view.scroll_offset.0, viewport_y + view.scroll_offset.1);
        // Every pointer move asks here, and finding the fixed boxes visits
        // the whole tree: it is done once, when the layout is stored.
        let hit = match view.held_fixed.as_deref() {
            Some([]) => layout.hit_test(page_point.0, page_point.1),
            Some(held) => layout.hit_test_scrolled_with(viewport_x, viewport_y, view.scroll_offset, held),
            None => layout.hit_test_scrolled(viewport_x, viewport_y, view.scroll_offset),
        };
        // A point of the window always has a target. Where no box is one
        // (`body { pointer-events: none }` under an open menu, whose
        // document listener waits for the press outside it), the root
        // element is, as in Chromium, even when it is `none` itself.
        // The layout's own root box has no node, so a hit that ends on it
        // (every box with a node stepped aside) is the same case.
        let root_element = || Some(view.document.as_ref()?.document_element()?.id.raw());
        match hit {
            Some(hit) if hit.node_id.is_some() => Some(hit),
            Some(mut hit) => {
                hit.node_id = root_element();
                Some(hit)
            }
            None => {
                let in_window = viewport_x >= 0.0
                    && viewport_y >= 0.0
                    && viewport_x < layout.dimensions.border_box().width;
                in_window.then(|| layout.hit_as_root_element(root_element()?, page_point.0, page_point.1))?
            }
        }
    }

    /// VIEWPORT coordinates in the coordinates of the boxes hit there:
    /// the document's, or the window's own inside a fixed box.
    pub(crate) fn layout_point(
        view: &ViewState,
        hit: Option<&rustkit_layout::HitTestResult>,
        viewport_x: f32,
        viewport_y: f32,
    ) -> (f32, f32) {
        if hit.is_some_and(|hit| hit.viewport_fixed) {
            (viewport_x, viewport_y)
        } else {
            (viewport_x + view.scroll_offset.0, viewport_y + view.scroll_offset.1)
        }
    }

    /// The element under VIEWPORT coordinates (a text run's element), as a
    /// raw NodeId.
    pub(crate) fn element_at_point(&self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> Option<usize> {
        let view = self.views.get(&id)?;
        let hit = Self::hit_at(view, viewport_x, viewport_y)?;
        let mut node = self.node(id, hit.node_id?)?;
        while !node.is_element() {
            node = node.parent()?;
        }
        Some(node.id.raw())
    }

    /// The `<input type=image>` at a VIEWPORT point, and the point from its padding
    /// edge in whole CSS pixels (Chrome 148: a click at (15, 10) on a button at the
    /// origin with a 3px border sends 12 and 7).
    pub(crate) fn image_click_at(&self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> Option<(usize, i32, i32)> {
        let raw = self.element_at_point(id, viewport_x, viewport_y)?;
        let node = self.node(id, raw)?;
        let is_image = node.tag_name().is_some_and(|t| t.eq_ignore_ascii_case("input"))
            && node.get_attribute("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("image"));
        if !is_image {
            return None;
        }
        // Where the window shows the box: every element scroller above it and the
        // page scroll moved, unless position:fixed holds it to the window (Chrome 148,
        // nav_forms2_cases.json). The offset is from the padding box.
        let view = self.views.get(&id)?;
        let (b, border) = select_popup_engine::viewport_rect_of(view.layout.as_deref()?, raw, view.scroll_offset)?;
        let (outer, pad) = (b.dimensions.border_box(), b.dimensions.padding_box());
        let x = viewport_x - (border.x + pad.x - outer.x);
        let y = viewport_y - (border.y + pad.y - outer.y);
        Some((raw, x.floor().max(0.0) as i32, y.floor().max(0.0) as i32))
    }

    /// An element (raw NodeId) and the elements above it, innermost first.
    pub(crate) fn element_chain(&self, id: EngineViewId, raw: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut node = self.node(id, raw);
        while let Some(n) = node {
            if n.is_element() {
                chain.push(n.id.raw());
            }
            node = n.parent();
        }
        chain
    }

    /// Fire `click` at an element (raw NodeId) for a release at VIEWPORT
    /// coordinates, and lay out what its listeners wrote. Returns false
    /// when a listener cancelled it.
    pub(crate) fn click_element(&mut self, id: EngineViewId, target: usize, viewport_x: f32, viewport_y: f32) -> bool {
        let Some(view) = self.views.get(&id) else {
            return true;
        };
        let origin = view
            .layout
            .as_ref()
            .and_then(|l| Self::box_origin(l, target))
            .unwrap_or((0.0, 0.0));
        let hit = Self::hit_at(view, viewport_x, viewport_y);
        let (doc_x, doc_y) = Self::layout_point(view, hit.as_ref(), viewport_x, viewport_y);
        let data = rustkit_bindings::MouseEventBindingData {
            client_x: viewport_x as f64,
            client_y: viewport_y as f64,
            screen_x: viewport_x as f64,
            screen_y: viewport_y as f64,
            offset_x: (doc_x - origin.0) as f64,
            offset_y: (doc_y - origin.1) as f64,
            ..Default::default()
        };
        let not_cancelled = self.fire_mouse(id, target, "click", &data);
        if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
            debug!(?id, error = %e, "relayout after a click failed");
        }
        not_cancelled
    }

    /// The padding-box origin of the first box `node` generated, in
    /// document coordinates.
    pub(crate) fn box_origin(b: &LayoutBox, node: usize) -> Option<(f32, f32)> {
        if b.node_id == Some(node) {
            let padding_box = b.dimensions.padding_box();
            return Some((padding_box.x, padding_box.y));
        }
        b.children.iter().find_map(|c| Self::box_origin(c, node))
    }

    /// DIALOGS: show the pages' alerts, confirms and prompts (their frames'
    /// too) with `handler`, from now on, in every view. `None` (the default,
    /// and what a headless capture keeps): none is shown, and each is
    /// answered as cancelled (confirm false, prompt null).
    pub fn set_dialog_handler(&mut self, handler: Option<EngineDialogHandler>) {
        *self.dialogs.borrow_mut() = handler;
    }

    /// The handler view `id`'s bindings ask: the engine's, at the time of
    /// the dialog, cloned out of its slot first (a handler that set another
    /// one would not be holding the slot).
    pub(crate) fn dialog_forwarder(&self, id: EngineViewId) -> rustkit_bindings::DialogHandler {
        let slot = self.dialogs.clone();
        Rc::new(move |request: &DialogRequest| {
            let handler = slot.borrow().clone();
            match handler {
                Some(handler) => handler(id, request),
                None => {
                    debug!(kind = ?request.kind, "Dialog not shown: no dialog handler");
                    DialogAnswer::Dismiss
                }
            }
        })
    }

    /// Deliver a primary-button release at VIEWPORT coordinates: `pointerup`,
    /// `mouseup`, then `click` at the element under the point, then the click's
    /// default actions (focus, link navigation) unless a listener called
    /// `preventDefault()` on the `click`. When the press landed on another
    /// element, the `click` goes to the nearest element both are in (UI
    /// Events §3.5) and no link is followed.
    /// Whatever the listeners wrote to the DOM is laid out before this
    /// returns.
    pub fn click_at_point(&mut self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> ClickOutcome {
        let _hold = wgate::hold("click");
        // The release of a drag ends it: `drop` and `dragend`, and no
        // `pointerup`, `mouseup` or `click` (drag_drop.rs).
        if let Some(outcome) = self.drag_release(id, viewport_x, viewport_y) {
            return outcome;
        }
        // An open `<select>` drop-down takes the release (and so does the
        // release of a press that closed one).
        if self.select_popup_release(id, viewport_x, viewport_y).is_some() {
            return ClickOutcome { focused: self.focused_tag(id), navigate: None };
        }
        let mut clicks = 1;
        if let Some(view) = self.views.get_mut(&id) {
            view.scrollbar_drag = None;
            view.primary_button_down = false;
            view.select_drag = None;
            clicks = std::mem::replace(&mut view.press_clicks, 1);
            view.event_clicks = clicks;
            let changed = std::mem::take(&mut *view.lay.active_chain.borrow_mut());
            view.pointer_restyle |= Self::chain_change_restyles(view, |reads| &reads.active, &changed);
        }
        self.dispatch_mouse_at_point(id, "pointerup", viewport_x, viewport_y);
        // CH2.E7: the release of a press on a scrollbar is a `mouseup` at
        // the scroller and nothing more: no `click`, no focus (Chrome).
        if self.views.get(&id).is_some_and(|v| v.scrollbar_pressed.is_some()) {
            let suppressed = self
                .views
                .get_mut(&id)
                .is_some_and(|view| std::mem::take(&mut view.compat_mouse_suppressed));
            if !suppressed {
                self.dispatch_mouse_at_point(id, "mouseup", viewport_x, viewport_y);
            }
            if let Some(view) = self.views.get_mut(&id) {
                view.scrollbar_pressed = None;
                view.press_target = None;
                view.press_settled_focus = false;
            }
            self.settle_pointer_restyle(id);
            return ClickOutcome { focused: self.focused_tag(id), navigate: None };
        }
        let suppressed = self
            .views
            .get_mut(&id)
            .is_some_and(|view| std::mem::take(&mut view.compat_mouse_suppressed));
        if !suppressed && !self.disabled_control_at_point(id, viewport_x, viewport_y) {
            self.dispatch_mouse_at_point(id, "mouseup", viewport_x, viewport_y);
        }
        // The focus moved at the press. What is left for the release is a
        // label: its click focuses the control it labels. A release with
        // no press before it (a caller that only clicks) does both here,
        // before `click` fires, so a `click` listener that focuses a field
        // has the last word.
        let pressed = self
            .views
            .get_mut(&id)
            .is_some_and(|view| std::mem::take(&mut view.press_settled_focus));
        let focus = if pressed { PointFocus::Label } else { PointFocus::Click };
        // A press elsewhere: the element the click goes to instead (`None`
        // inside when the two share no element).
        let pressed_on = self.views.get_mut(&id).and_then(|view| view.press_target.take());
        let released_on = self.element_at_point(id, viewport_x, viewport_y);
        let elsewhere = match (pressed_on, released_on) {
            (Some(pressed_on), Some(released_on)) if pressed_on != released_on => {
                let above = self.element_chain(id, released_on);
                Some(self.element_chain(id, pressed_on).into_iter().find(|n| above.contains(n)))
            }
            _ => None,
        };
        if elsewhere.is_none() {
            self.focus_point(id, viewport_x, viewport_y, focus);
        }
        // A submit made outside a click (a timer, a callback) has nobody to
        // navigate for it yet; this click must not pick it up.
        self.take_submit_request(id);
        // An image button this click submits sends where it was hit.
        let image_click = if elsewhere.is_none() { self.image_click_at(id, viewport_x, viewport_y) } else { None };
        if let Some(view) = self.views.get(&id) {
            view.image_click.set(image_click);
        }
        // A disabled form control takes no click from the user: no event,
        // and no default action for anything around it (HTML §4.10.18.5).
        let not_cancelled = match elsewhere {
            None => {
                !self.disabled_control_at_point(id, viewport_x, viewport_y)
                    && self.dispatch_mouse_at_point(id, "click", viewport_x, viewport_y)
            }
            Some(None) => false,
            Some(Some(target)) => {
                !self.node(id, target).is_some_and(Self::in_disabled_control)
                    && self.click_element(id, target, viewport_x, viewport_y)
            }
        };
        // The second click of a double-click: `dblclick` after `click`.
        if clicks == 2 && elsewhere.is_none() && !self.disabled_control_at_point(id, viewport_x, viewport_y) {
            self.dispatch_mouse_at_point(id, "dblclick", viewport_x, viewport_y);
        }
        // The click submitted a form (a submit button's activation, or a
        // listener's `requestSubmit()`) and no `submit` listener cancelled.
        let submitted = self.take_submit_request(id).and_then(|(form, submitter)| {
            let form = self
                .views
                .get(&id)?
                .document
                .as_ref()?
                .get_node(rustkit_dom::NodeId::new(form))?;
            self.form_submission(id, &form, submitter)
                .and_then(|sub| self.submission_here(id, sub))
        });
        if let Some(view) = self.views.get(&id) {
            view.image_click.set(None);
        }
        let focused = self.focused_tag(id);
        // The listeners may have moved or replaced what is under the point;
        // the default action reads the layout they left behind.
        let from_form = submitted.is_some();
        let navigate = if submitted.is_some() {
            submitted
        } else if not_cancelled && elsewhere.is_none() {
            // A press that ended on another element follows no link, not
            // even one both elements are in: Chrome starts a drag of the
            // link there and sends no click at all (oracle probe,
            // 2026-10-04).
            self.follow_link_at_point(id, viewport_x, viewport_y)
        } else {
            None
        };
        // The click's own default action comes after its listeners, so it
        // is the later navigation and the one that happens: a URL a
        // listener assigned on the way is not left for the next turn.
        if navigate.is_some() {
            if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
                bindings.take_navigation_requests();
                // The dropped request's link policy goes with it.
                bindings.take_navigation_referrer_policy();
            }
        }
        // The embedder loads what the click asked for: it carries this page as its initiator, with the
        // click's user activation and the link's own referrer policy over the page's (a form has none
        // that counts: Chrome 148 ignores its `rel=noreferrer`) (NAV-INITIATOR-METADATA).
        if let Some(url) = &navigate {
            let own = if from_form { None } else { self.link_referrer_policy_at_point(id, viewport_x, viewport_y) };
            self.hold_nav_initiator(id, url, own);
        }
        self.settle_pointer_restyle(id);
        ClickOutcome { focused, navigate }
    }

    /// Whether the point is on a disabled form control (HTML §4.10.18.5):
    /// the nearest control at or above the element hit has `disabled`, or
    /// sits in a `<fieldset disabled>` outside that fieldset's first
    /// `<legend>`.
    pub(crate) fn disabled_control_at_point(&self, id: EngineViewId, viewport_x: f32, viewport_y: f32) -> bool {
        let node = (|| {
            let view = self.views.get(&id)?;
            let hit = Self::hit_at(view, viewport_x, viewport_y)?;
            view.document.as_ref()?.get_node(rustkit_dom::NodeId::new(hit.node_id?))
        })();
        node.is_some_and(Self::in_disabled_control)
    }

    /// Whether `node` is, or is inside, a disabled form control.
    pub(crate) fn in_disabled_control(node: Rc<Node>) -> bool {
        let control = (|| {
            let mut node = node;
            loop {
                if let Some(tag) = node.tag_name() {
                    let tag = tag.to_ascii_lowercase();
                    if matches!(tag.as_str(), "button" | "input" | "select" | "textarea" | "option" | "optgroup") {
                        return Some(node);
                    }
                }
                node = node.parent()?;
            }
        })();
        let Some(control) = control else {
            return false;
        };
        if control.get_attribute("disabled").is_some() {
            return true;
        }
        let is = |node: &Rc<Node>, tag: &str| node.tag_name().is_some_and(|t| t.eq_ignore_ascii_case(tag));
        let mut child = control;
        while let Some(parent) = child.parent() {
            if is(&parent, "fieldset") && parent.get_attribute("disabled").is_some() {
                let first_legend = parent.children().into_iter().find(|c| is(c, "legend"));
                if first_legend.is_none_or(|legend| legend.id != child.id) {
                    return true;
                }
            }
            child = parent;
        }
        false
    }

    /// Fire one mouse event at the element hit at VIEWPORT coordinates and
    /// flush its DOM writes. Returns false when a listener cancelled it.
    pub(crate) fn dispatch_mouse_at_point(
        &mut self,
        id: EngineViewId,
        event_type: &str,
        viewport_x: f32,
        viewport_y: f32,
    ) -> bool {
        let buttons = if matches!(event_type, "mousedown" | "pointerdown") { 1 } else { 0 };
        self.dispatch_mouse_button(id, event_type, viewport_x, viewport_y, 0, buttons)
    }

    /// [`Self::dispatch_mouse_at_point`] for any button. `detail` is the
    /// click count for a press, release, `click` or `auxclick`, 2 for
    /// `dblclick`, 0 for the rest (Chromium 143, CH2.E4).
    pub(crate) fn dispatch_mouse_button(
        &mut self,
        id: EngineViewId,
        event_type: &str,
        viewport_x: f32,
        viewport_y: f32,
        button: i16,
        buttons: u16,
    ) -> bool {
        let Some(view) = self.views.get_mut(&id) else {
            return true;
        };
        let Some(hit) = Self::hit_at(view, viewport_x, viewport_y) else {
            return true;
        };
        // A text run is hit, but mouse events target its element.
        let target = hit.node_id.and_then(|raw| {
            let doc = view.document.as_ref()?;
            let mut node = doc.get_node(rustkit_dom::NodeId::new(raw))?;
            while !node.is_element() {
                node = node.parent()?;
            }
            Some(node.id.raw())
        });
        // A press on a scrollbar keeps its events on the scroller.
        let Some(target) = view.scrollbar_pressed.or(target) else {
            return true;
        };
        let data = rustkit_bindings::MouseEventBindingData {
            client_x: viewport_x as f64,
            client_y: viewport_y as f64,
            screen_x: viewport_x as f64,
            screen_y: viewport_y as f64,
            offset_x: hit.local_x as f64,
            offset_y: hit.local_y as f64,
            button,
            buttons,
            detail: Some(match event_type {
                "mousedown" | "mouseup" | "click" | "auxclick" => view.event_clicks.max(1),
                "dblclick" => 2,
                _ => 0,
            }),
            ..Default::default()
        };
        let not_cancelled = self.fire_mouse(id, target, event_type, &data);
        if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
            debug!(?id, error = %e, "relayout after mouse event failed");
        }
        not_cancelled
    }

    /// Fire one mouse event at an element (raw NodeId) and file what its
    /// listeners threw. Returns false when a listener cancelled it. The
    /// caller flushes the DOM writes.
    pub(crate) fn fire_mouse(
        &mut self,
        id: EngineViewId,
        target: usize,
        event_type: &str,
        data: &rustkit_bindings::MouseEventBindingData,
    ) -> bool {
        let not_cancelled = self.run_listeners(id, target, event_type, true, |bindings| {
            bindings.fire_mouse_event(target, event_type, data)
        });
        debug!(?id, event_type, target, not_cancelled, "Mouse event dispatched");
        not_cancelled
    }

    /// Run the listeners of one input event `fire` dispatches, in a live
    /// turn, and file what they threw. `fallback` is the answer when there
    /// is no page, a listener threw, or the document is being left.
    /// `target` (a raw NodeId) is for the log only.
    pub(crate) fn run_listeners<T>(
        &mut self,
        id: EngineViewId,
        target: usize,
        event_type: &str,
        fallback: T,
        fire: impl FnOnce(&DomBindings) -> Result<T, rustkit_bindings::BindingError>,
    ) -> T {
        let Some(view) = self.views.get_mut(&id) else {
            return fallback;
        };
        let Some(bindings) = view.doc.bindings.as_ref().filter(|_| !view.doc.script_retired) else {
            return fallback;
        };
        // The window has asked to leave this document (`navigate`,
        // `load_html`, a reload's cancel): its interrupt word is ALL until
        // the next document commits, and a listener run now is refused at
        // its first opcode. Not dispatched at all: until S2's reopening
        // each refusal was a "stopped at the script budget" line, an
        // over-budget record in the Inspector and a stop note of its own
        // (959 lines in one hand test, all for the page being left). A
        // navigation that ends without a commit lifts the word, and the
        // document hears input again.
        if view.control.stops_all() {
            debug!(?id, event_type, target, "Input event not dispatched: the document is being left");
            return fallback;
        }
        let source = format!("event:{event_type}");
        let _turn = rustkit_js::DiagTurn::enter("live");
        let armed = arm_live_turn(&self.config, bindings);
        let fired = fire(bindings);
        let stopped = end_live_turn(&self.config, armed, bindings, &source);
        let answer = match fired {
            Ok(answer) => answer,
            Err(e) => {
                // A stopped listener's error is the stop itself, which has
                // its own record.
                if stopped.is_none() {
                    let record = ScriptRecord {
                        source: source.clone(),
                        bytes: 0,
                        elapsed_ms: 0,
                        outcome: ScriptOutcome::Threw(e.to_string()),
                    };
                    inspector_glue::log_script(&mut view.doc.script_log, &view.inspector, record);
                }
                fallback
            }
        };
        inspector_glue::drain_reports(bindings, &view.inspector, &mut view.doc.script_log, &source, 0);
        view.doc.script_log.extend(stopped);
        answer
    }

    /// Deliver a key to the focused form control.
    ///
    /// `key_code` uses the Win32 virtual-key numbering that
    /// `rustkit_dom::forms::keyboard` already speaks (the model predates any
    /// platform wiring); `key` carries the typed character for insertions.
    /// Returns true when the control's value or caret changed, i.e. when the
    /// caller must relayout.
    ///
    /// With nothing focused the page still hears `keydown`, at its active
    /// element (the body unless script focused something). Then true means
    /// a listener cancelled it: the key was the page's (a shortcut), and
    /// the caller must not apply its own default (scrolling).
    pub fn handle_text_key(
        &mut self,
        id: EngineViewId,
        key_code: u32,
        key: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        let _hold = wgate::hold("key");

        // An open `<select>` drop-down takes the keys; the page hears none.
        if let Some(changed) = self.select_popup_key(id, key_code, key, ctrl, alt) {
            return changed;
        }
        self.note_key_held(id, key_code, key);

        // CH2.E22: Tab and Shift+Tab move the focus once the page let the
        // keydown through (sequential focus navigation).
        // The keydown goes to the page's focused element (a button or a
        // link has no engine focus), as Chromium's goes to activeElement.
        if key_code == 0x09 && !ctrl && !alt {
            let at = self.page_focus(id);
            if self.fire_key(id, at, "keydown", key_code, key, ctrl, shift, alt) {
                self.sequential_focus(id, shift);
            }
            return true;
        }
        // A key that types a character (and Enter) is followed by `keypress`
        // when its keydown was not cancelled (UI Events §7.3; Chrome for
        // Testing 148: Escape, Backspace and the arrows have none).
        let types_character = key_code == 0x0D || (!ctrl && Self::is_typed_character(key));
        let Some(focused) = self.views.get(&id).and_then(|v| v.lay.focused_node.get()) else {
            let not_cancelled = self.fire_key(id, None, "keydown", key_code, key, ctrl, shift, alt)
                && (!types_character || self.fire_key(id, None, "keypress", key_code, key, ctrl, shift, alt));
            // A focused button: Enter clicks it at the keydown; Space's
            // keydown is taken (no scroll) and clicks it at the keyup
            // (Chromium 143, CH2.E22).
            if let Some(button) = self.page_focus(id).filter(|raw| self.is_key_activated_button(id, *raw)) {
                if key_code == 0x0D && !ctrl && !alt {
                    if not_cancelled {
                        self.click_element(id, button, 0.0, 0.0);
                    }
                    return true;
                }
                if key == " " && !ctrl && !alt {
                    if let Some(view) = self.views.get_mut(&id) {
                        view.space_armed = not_cancelled.then_some(button);
                    }
                    return true;
                }
            }
            return !not_cancelled;
        };
        // A focused checkbox or radio button takes no text: Space's keydown
        // is taken and clicks it at the keyup, like a button's.
        if key_code != 0x0D && self.is_checkable_input(id, focused.raw()) {
            let not_cancelled = self.fire_key(id, Some(focused.raw()), "keydown", key_code, key, ctrl, shift, alt);
            if key == " " && !ctrl && !alt {
                if let Some(view) = self.views.get_mut(&id) {
                    view.space_armed = not_cancelled.then_some(focused.raw());
                }
                return true;
            }
            return false;
        }
        // The page hears the key first; a cancelled keydown types nothing.
        // Enter's keydown is `submit_focused_form`'s, which the caller
        // tries before this.
        if key_code != 0x0D
            && !self.fire_key(id, Some(focused.raw()), "keydown", key_code, key, ctrl, shift, alt)
        {
            return false;
        }
        // Then `keypress`, and in a text field or an editing host
        // `textInput` with the text; cancelling either types nothing.
        if key_code != 0x0D && types_character {
            if !self.fire_key(id, Some(focused.raw()), "keypress", key_code, key, ctrl, shift, alt) {
                return false;
            }
            let editable = self.focused_is_text_control(id) || self.is_editing_host(id, focused.raw());
            if editable && !self.fire_key(id, Some(focused.raw()), "textInput", key_code, key, ctrl, shift, alt) {
                return false;
            }
        }
        self.text_key_default(id, focused.raw(), key_code, key, ctrl, shift, alt)
    }

    /// `key` is one typed character (not a named key such as `Escape`).
    pub(crate) fn is_typed_character(key: &str) -> bool {
        let mut chars = key.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if !c.is_control())
    }

    /// What a key does in the focused element `focused` once its keydown
    /// was not cancelled: edit a contenteditable host, a drop-down or a
    /// text control. Whether a value or caret changed.
    pub(crate) fn text_key_default(
        &mut self,
        id: EngineViewId,
        focused: usize,
        key_code: u32,
        key: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        use rustkit_dom::forms::{keyboard, KeyHandleResult};
        // A contenteditable host: the page's DOM is what is edited.
        if self.is_editing_host(id, focused) {
            return self.editable_key(id, focused, key_code, key, ctrl);
        }
        // A focused, closed drop-down: keys open it or change its value.
        if let Some(changed) = self.closed_select_key(id, focused, key_code, key, ctrl, alt) {
            return changed;
        }
        let Some(lay) = self.views.get(&id).map(|v| v.lay.clone()) else {
            return false;
        };
        // `ctrl` is the command modifier: the window passes Ctrl-or-Cmd.
        let platform = rustkit_dom::forms::KeyPlatform::current();
        if let Some(command) = keyboard::command_for_key(platform, key_code, key, ctrl, shift, alt) {
            if let Some(changed) = self.user_edit_command(id, focused, &command) {
                return changed;
            }
        }
        // The edit state is borrowed for the key only: the flush below
        // writes script's control values into the same map.
        let (result, value) = {
            let edit_states = lay.edit_states.borrow();
            let Some(state) = edit_states.get(&focused) else {
                return false;
            };
            let result = keyboard::handle_key(
                state, None, &*self.clipboard, platform, key_code, key, ctrl, shift, alt,
            );
            (result, state.value())
        };
        if matches!(result, KeyHandleResult::ValueChanged) {
            // Script reads `value` from the bindings; keep it current,
            // then tell the page.
            let mut stopped = None;
            if let Some(view) = self.views.get(&id) {
                if let Some(bindings) = view.live_bindings() {
                    bindings.sync_control_value(focused, value);
                    // As `fire_mouse`: a document being left hears no
                    // `input`; its control's value is kept current all the
                    // same.
                    if !view.control.stops_all() {
                        let typed = (!key.is_empty() && !ctrl).then_some(key);
                        let _turn = rustkit_js::DiagTurn::enter("live");
                        let armed = arm_live_turn(&self.config, bindings);
                        if let Err(e) = bindings.fire_input_event(focused, typed) {
                            debug!(?id, error = %e, "input listener threw");
                        }
                        stopped = end_live_turn(&self.config, armed, bindings, "event:input");
                    }
                }
            }
            if let (Some(stopped), Some(view)) = (stopped, self.views.get_mut(&id)) {
                view.script_log.push(stopped);
            }
            if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
                debug!(?id, error = %e, "relayout after input event failed");
            }
        }
        matches!(
            result,
            KeyHandleResult::ValueChanged | KeyHandleResult::SelectionChanged
        )
    }

    /// An edit command (a clipboard, history or delete-word shortcut) in the
    /// focused control `node`, through the page's bindings: `beforeinput`,
    /// the edit on the shared edit state, `input`, then a layout of what
    /// changed. Whether the value or selection changed; `None` when the
    /// page has no bindings (the caller applies the key to the edit state
    /// itself, without events).
    pub(crate) fn user_edit_command(
        &mut self,
        id: EngineViewId,
        node: usize,
        command: &rustkit_dom::forms::EditCommand,
    ) -> Option<bool> {
        let bindings = self.views.get(&id)?.live_bindings()?;
        let _turn = rustkit_js::DiagTurn::enter("live");
        let armed = arm_live_turn(&self.config, bindings);
        let outcome = bindings.user_edit(node, command).unwrap_or_else(|e| {
            debug!(?id, error = %e, "edit command listener threw");
            Default::default()
        });
        let stopped = end_live_turn(&self.config, armed, bindings, "event:input");
        if let (Some(stopped), Some(view)) = (stopped, self.views.get_mut(&id)) {
            view.script_log.push(stopped);
        }
        if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
            debug!(?id, error = %e, "relayout after edit command failed");
        }
        Some(outcome.changed || outcome.selection_changed)
    }

    /// The key was released: `keyup` at the focused element, or at the
    /// page's active element when nothing is focused. Same key arguments
    /// as [`Self::handle_text_key`]. What its listeners wrote is laid out.
    pub fn handle_key_up(
        &mut self,
        id: EngineViewId,
        key_code: u32,
        key: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) {
        let _hold = wgate::hold("key_up");
        self.note_key_released(id, key_code, key);
        let focused = self.views.get(&id).and_then(|v| v.lay.focused_node.get()).map(|n| n.raw());
        let not_cancelled = self.fire_key(id, focused, "keyup", key_code, key, ctrl, shift, alt);
        // The Space a focused button took at its keydown clicks it now
        // (CH2.E22).
        let armed = self.views.get_mut(&id).and_then(|v| v.space_armed.take());
        if let Some(button) = armed.filter(|b| key == " " && not_cancelled && self.page_focus(id) == Some(*b)) {
            self.click_element(id, button, 0.0, 0.0);
        }
    }

    /// Get the current scroll offset of a view.
    pub fn get_scroll_offset(&self, id: EngineViewId) -> Result<(f32, f32), EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        Ok(view.scroll_offset)
    }

    /// Set the scroll offset directly.
    pub fn set_scroll_offset(
        &mut self,
        id: EngineViewId,
        x: f32,
        y: f32,
    ) -> Result<(), EngineError> {
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;

        view.scroll_offset = (
            x.max(0.0).min(view.max_scroll_offset.0),
            y.max(0.0).min(view.max_scroll_offset.1),
        );

        debug!(?id, offset = ?view.scroll_offset, "Scroll offset set");
        Ok(())
    }

    /// Focus a view.
    pub fn focus_view(&self, id: EngineViewId) -> Result<(), EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        debug!(?id, "Focusing view");

        self.presenter.as_ref().unwrap().focus(view.viewhost_id)?;

        Ok(())
    }

    /// The user made an input on view `id` (LAT1c: input-to-present),
    /// noted before it is dispatched. Every one rides the next commit the
    /// view makes, except moves, which are sampled: the earliest since the
    /// last commit. Inputs whose turn moves no frame are counted
    /// `no_frame` at the next `render_changed_views`.
    pub fn note_input(&mut self, id: EngineViewId, mark: InputMark) {
        if let Some(view) = self.views.get_mut(&id) {
            if mark.kind.sampled() && view.input_pending.iter().any(|m| m.kind.sampled()) {
                return;
            }
            if view.input_pending.len() >= MAX_PENDING_INPUTS {
                // A page that commits nothing for this long: what is past
                // the cap is not measured, and said so.
                view.inputs_unpresented = view.inputs_unpresented.saturating_add(1);
                return;
            }
            view.input_pending.push(mark);
        }
    }

    /// The inputs pending on view `id` will present no frame of their own
    /// (its frame did not move, or a navigation replaces the document):
    /// they are counted `no_frame` on the next commit.
    pub(crate) fn retire_pending_inputs(&mut self, id: EngineViewId) {
        if let Some(view) = self.views.get_mut(&id) {
            let n = view.input_pending.len() as u32;
            view.input_pending.clear();
            view.inputs_unpresented = view.inputs_unpresented.saturating_add(n);
        }
    }

    /// Handle a view event from the viewhost.
    /// Returns a default navigation for the embedder to load asynchronously.
    #[cfg(windows)]
    pub fn handle_view_event(&mut self, event: rustkit_viewhost::ViewEvent) -> Option<(EngineViewId, String)> {
        use rustkit_viewhost::ViewEvent;

        match event {
            ViewEvent::Resized {
                view_id: viewhost_id,
                bounds,
                dpi: _,
            } => {
                // Find engine view id for this viewhost id
                if let Some((id, _)) = self
                    .views
                    .iter()
                    .find(|(_, v)| v.viewhost_id == viewhost_id)
                {
                    let id = *id;
                    let _ = self.set_view_bounds(
                        id,
                        rustkit_viewhost::Bounds::new(
                            bounds.x,
                            bounds.y,
                            bounds.width,
                            bounds.height,
                        ),
                    );
                }
            }
            ViewEvent::Focused {
                view_id: viewhost_id,
            } => {
                if let Some((id, view)) = self
                    .views
                    .iter_mut()
                    .find(|(_, v)| v.viewhost_id == viewhost_id)
                {
                    view.view_focused = true;
                    view.view_blurred = false;
                    if let Some(bindings) = view.live_bindings() {
                        let _ = bindings.set_view_focused(true);
                    }
                    let _ = self
                        .event_tx
                        .send(EngineEvent::ViewFocused { view_id: *id });
                }
            }
            ViewEvent::Blurred {
                view_id: viewhost_id,
            } => {
                if let Some((id, view)) = self
                    .views
                    .iter_mut()
                    .find(|(_, v)| v.viewhost_id == viewhost_id)
                {
                    view.view_focused = false;
                    view.view_blurred = true;
                    if let Some(bindings) = view.live_bindings() {
                        let _ = bindings.set_view_focused(false);
                    }
                    // A drag whose release went to another window ends here.
                    let id = *id;
                    self.cancel_drag(id);
                }
            }
            ViewEvent::Input {
                view_id: viewhost_id,
                event: input_event,
            } => {
                return self.handle_input_event(viewhost_id, input_event);
            }
            _ => {}
        }
        None
    }

    /// Handle an input event.
    #[cfg(windows)]
    pub(crate) fn handle_input_event(&mut self, viewhost_id: ViewId, event: rustkit_core::InputEvent) -> Option<(EngineViewId, String)> {
        use rustkit_core::InputEvent;

        // Find the view
        let engine_id = self
            .views
            .iter()
            .find(|(_, v)| v.viewhost_id == viewhost_id)
            .map(|(id, _)| *id);

        let Some(engine_id) = engine_id else {
            return None;
        };

        match event {
            InputEvent::Mouse(mouse_event) => {
                return self.handle_mouse_event(engine_id, mouse_event).map(|url| (engine_id, url));
            }
            InputEvent::Key(key_event) => {
                self.handle_key_event(engine_id, key_event);
            }
            InputEvent::Focus(focus_event) => {
                // Focus events are handled via ViewEvent::Focused/Blurred
                let _ = focus_event;
            }
        }
        None
    }

    /// Route native pointer input through the same page APIs as the macOS
    /// embedder. Return default navigation to the shell; never load while
    /// dispatching an input event (the shell owns the async runtime).
    #[cfg(windows)]
    pub(crate) fn handle_mouse_event(&mut self, view_id: EngineViewId, event: rustkit_core::MouseEvent) -> Option<String> {
        use rustkit_core::{MouseButton, MouseEventType};
        let x = event.position.x as f32;
        let y = event.position.y as f32;
        match event.event_type {
            MouseEventType::MouseDown if event.button == MouseButton::Primary => {
                self.mouse_down_at_point(view_id, x, y);
            }
            MouseEventType::MouseUp if event.button == MouseButton::Primary => {
                return self.click_at_point(view_id, x, y).navigate;
            }
            MouseEventType::MouseMove | MouseEventType::MouseEnter => {
                self.mouse_move_at_point(view_id, x, y);
            }
            MouseEventType::MouseLeave => self.mouse_leave(view_id),
            MouseEventType::Wheel => {
                // ViewHost reports wheel notches (120 native units), whereas
                // scroll_view takes pixels. Three 40px lines per notch.
                let _ = self.scroll_view(view_id, event.delta.x as f32 * 120.0, event.delta.y as f32 * 120.0);
            }
            _ => {}
        }
        None
    }

    /// Handle a keyboard event.
    #[cfg(windows)]
    pub(crate) fn handle_key_event(&mut self, view_id: EngineViewId, event: rustkit_core::KeyEvent) {
        use rustkit_core::{KeyCode, KeyEventType};

        let view = match self.views.get_mut(&view_id) {
            Some(v) => v,
            None => return,
        };

        // Only process keyboard events if the view has focus
        if !view.view_focused {
            return;
        }

        trace!(?view_id, key = ?event.key_code, event_type = ?event.event_type, "Key event");

        // Handle Tab key for focus navigation
        if event.event_type == KeyEventType::KeyDown && event.key_code == KeyCode::Tab {
            // TODO: Implement Tab navigation between focusable elements
            // This requires traversing the DOM to find all focusable elements
            // (elements with tabindex, form controls, links, buttons)
            // and moving focus to the next/previous one based on Shift key
            trace!(?view_id, "Tab navigation not yet implemented");
        }

        // Dispatch to focused element via DOM events
        if let (Some(focused_id), Some(document)) = (view.lay.focused_node.get(), &view.document) {
            use rustkit_dom::events::{DomEvent, Event, EventDispatcher, KeyboardEventData};

            if let Some(focused_node) = document.get_node(focused_id) {
                let event_type_str = match event.event_type {
                    KeyEventType::KeyDown => "keydown",
                    KeyEventType::KeyUp => "keyup",
                    KeyEventType::Input => "keypress",
                };

                // rustkit-core's KeyEvent already carries the DOM `key`
                // value (the view host fills it from the platform event);
                // the old per-variant table referenced KeyCode variants
                // (`Char`, `Left`, ...) that do not exist and had never
                // compiled on Windows.
                let key_str = if event.key.is_empty() {
                    format!("{:?}", event.key_code)
                } else {
                    event.key.clone()
                };

                let keyboard_event = Event::new_trusted(event_type_str, true, true);
                let keyboard_data = KeyboardEventData {
                    key: key_str.clone(),
                    code: format!("{:?}", event.key_code),
                    repeat: false, // TODO: track repeat state
                    ctrl_key: event.modifiers.ctrl,
                    alt_key: event.modifiers.alt,
                    shift_key: event.modifiers.shift,
                    meta_key: event.modifiers.meta,
                    location: 0, // TODO: detect key location
                };

                let mut dom_event = DomEvent::Keyboard(keyboard_event, keyboard_data);

                // Build ancestor chain
                let mut ancestors = Vec::new();
                let mut current = focused_node.parent();
                while let Some(node) = current {
                    ancestors.push(node.clone());
                    current = node.parent();
                }
                ancestors.reverse(); // Root to parent order

                let prevented =
                    !EventDispatcher::dispatch(&mut dom_event, &focused_node, &ancestors);

                if prevented {
                    trace!(?view_id, key = ?key_str, "Keyboard event default prevented");
                }
            }
        }
    }

    /// Focus a DOM node in a view.
    pub fn focus_element(
        &mut self,
        view_id: EngineViewId,
        node_id: rustkit_dom::NodeId,
    ) -> Result<(), EngineError> {
        use rustkit_dom::events::{DomEvent, Event, EventDispatcher, FocusEventData};

        let view = self
            .views
            .get_mut(&view_id)
            .ok_or(EngineError::ViewNotFound(view_id))?;

        let old_focused = view.lay.focused_node.get();
        view.lay.focused_node.set(Some(node_id));

        // Dispatch blur event to old focused element
        if let (Some(old_id), Some(document)) = (old_focused, &view.document) {
            if let Some(old_node) = document.get_node(old_id) {
                let blur_event = Event::new_trusted("blur", false, false);
                let focus_data = FocusEventData {
                    related_target: Some(node_id),
                };
                let mut dom_event = DomEvent::Focus(blur_event, focus_data);

                // Build ancestor chain
                let mut ancestors = Vec::new();
                let mut current = old_node.parent();
                while let Some(node) = current {
                    ancestors.push(node.clone());
                    current = node.parent();
                }
                ancestors.reverse(); // Root to parent order

                EventDispatcher::dispatch(&mut dom_event, &old_node, &ancestors);
            }
        }

        // Dispatch focus event to new focused element
        if let Some(document) = &view.document {
            if let Some(new_node) = document.get_node(node_id) {
                let focus_event = Event::new_trusted("focus", false, false);
                let focus_data = FocusEventData {
                    related_target: old_focused,
                };
                let mut dom_event = DomEvent::Focus(focus_event, focus_data);

                // Build ancestor chain
                let mut ancestors = Vec::new();
                let mut current = new_node.parent();
                while let Some(node) = current {
                    ancestors.push(node.clone());
                    current = node.parent();
                }
                ancestors.reverse(); // Root to parent order

                EventDispatcher::dispatch(&mut dom_event, &new_node, &ancestors);
            }
        }

        debug!(?view_id, ?node_id, ?old_focused, "Focus changed");
        Ok(())
    }

    /// Blur the currently focused element.
    pub fn blur_element(&mut self, view_id: EngineViewId) -> Result<(), EngineError> {
        use rustkit_dom::events::{DomEvent, Event, EventDispatcher, FocusEventData};

        let view = self
            .views
            .get_mut(&view_id)
            .ok_or(EngineError::ViewNotFound(view_id))?;

        let old_focused = view.lay.focused_node.take();

        // Dispatch blur event to old focused element
        if let (Some(old_id), Some(document)) = (old_focused, &view.document) {
            if let Some(old_node) = document.get_node(old_id) {
                let blur_event = Event::new_trusted("blur", false, false);
                let focus_data = FocusEventData {
                    related_target: None,
                };
                let mut dom_event = DomEvent::Focus(blur_event, focus_data);

                // Build ancestor chain
                let mut ancestors = Vec::new();
                let mut current = old_node.parent();
                while let Some(node) = current {
                    ancestors.push(node.clone());
                    current = node.parent();
                }
                ancestors.reverse(); // Root to parent order

                EventDispatcher::dispatch(&mut dom_event, &old_node, &ancestors);
            }
        }

        debug!(?view_id, ?old_focused, "Element blurred");
        Ok(())
    }

    /// Get the currently focused node in a view.
    pub fn get_focused_element(&self, view_id: EngineViewId) -> Option<rustkit_dom::NodeId> {
        self.views.get(&view_id).and_then(|v| v.lay.focused_node.get())
    }
}
