use super::*;

impl Engine {
    /// #1839 R2: view `id` shows the app's tab `app_tab` from its next
    /// document on. `sessionStorage` is the tab's: the app, which shows every
    /// tab in one view, names the tab before it loads that tab's page, so two
    /// tabs on one origin keep their own areas and a tab shown again finds
    /// its own. With a view per tab (MULTI-VIEW-TABS) the view's own tab
    /// serves and the app need not call this.
    pub fn set_storage_tab(&mut self, id: EngineViewId, app_tab: u64) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.app_storage_tab == Some(app_tab) {
            return;
        }
        web_storage::hide(view.storage_key());
        view.app_storage_tab = Some(app_tab);
    }

    /// Execute JavaScript in a view.
    pub fn execute_script(
        &mut self,
        id: EngineViewId,
        script: &str,
    ) -> Result<String, EngineError> {
        self.script_turn(id, |bindings| bindings.evaluate(script))
    }

    /// [`Self::execute_script`] with `script` run as a script of the
    /// page's own, not as the host's (`DomBindings::evaluate_as_page_script`):
    /// what it rejects is announced to the page. For tests whose script
    /// stands for a page's.
    #[doc(hidden)]
    pub fn execute_as_page_script(&mut self, id: EngineViewId, script: &str) -> Result<String, EngineError> {
        self.script_turn(id, |bindings| bindings.evaluate_as_page_script(script))
    }

    /// A resize observation held for an animation frame (REPORT-CHART-0x0: Chrome runs the
    /// frame's callbacks first) when no turn is to come: run that frame's callbacks as one round,
    /// then the turn's observer tick delivers it, in Chrome's order. The engine does it once at
    /// the end of every load (a load runs no frame of its own, so a load-only capture, an MCP
    /// render or a smoke frame would never get it), and a capture does it again after its
    /// actions. Nothing held, nothing run: a page with no held observation gets no frame here.
    pub fn run_held_observation_frame(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        let held = self
            .views
            .get(&id)
            .and_then(|v| v.live_bindings())
            .is_some_and(|b| b.resize_held());
        if !held {
            return Ok(());
        }
        self.execute_host_turn(
            id,
            &format!("return __rk.pendingFrameRound({MAX_LIVE_TIMER_CALLBACKS});"),
            &[],
        )
        .map(|_| ())
    }

    /// [`Self::execute_script`] for one of the engine's own entry points:
    /// `body` is a function body whose `__rk` is the host object, which no
    /// page script reaches (`return __rk.fragmentNavigation(__a[0]);`), and
    /// `strings` are read in it as `__a[0]`, `__a[1]`, ... (text that must
    /// not be in script source). The same turn: armed, flushed, recorded.
    pub(crate) fn execute_host_turn(
        &mut self,
        id: EngineViewId,
        body: &str,
        strings: &[&str],
    ) -> Result<String, EngineError> {
        self.script_turn(id, |bindings| bindings.host_turn(body, strings))
    }

    /// One turn of script on view `id`: armed against a runaway, its DOM
    /// writes flushed (also when it threw), a stop recorded.
    pub(crate) fn script_turn(
        &mut self,
        id: EngineViewId,
        run: impl FnOnce(&DomBindings) -> Result<rustkit_js::JsValue, rustkit_bindings::BindingError>,
    ) -> Result<String, EngineError> {
        // The app runs page code from the window thread here (the chrome's
        // IPC path, a toolbar's `history.back()`): a W-gate entry, so a
        // listener that spins without writing to the DOM is still seen.
        let _hold = wgate::hold("script");
        let doc = &mut self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?.doc;

        let retired = doc.script_retired;
        let bindings = doc.bindings.as_ref().filter(|_| !retired).ok_or_else(|| {
            EngineError::JsError(if retired {
                "JavaScript stopped: the engine panicked in this page's script".into()
            } else {
                "JavaScript not initialized".into()
            })
        })?;

        // A script that threw may still have written to the DOM before it
        // did, so the flush runs either way.
        let turn = wgate::script_turn();
        // This path starts no turn of its own, so without arming one the
        // only bound on a `while (true) {}` typed into the devtools console
        // (or sent by the chrome) is the loop-iteration cap (JS1).
        let armed = arm_live_turn(&self.config, bindings);
        let result = {
            let _loan = forced_reuse::LayoutLoan::new(&mut doc.layout, &doc.lay);
            run(bindings)
        };
        let stopped = end_live_turn(&self.config, armed, bindings, "eval");
        drop(turn);
        #[cfg(test)]
        let held = HOLD_SCRIPT_FLUSH.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let held = false;
        if !held {
            self.flush_script_dom_writes(id, None)?;
        }
        if let (Some(stopped), Some(view)) = (stopped, self.views.get_mut(&id)) {
            view.script_log.push(stopped);
        }
        // WEB-STORAGE-ORIGIN: what this script wrote to `localStorage` reaches
        // this engine's other views of the origin now; views of other engines
        // take theirs at their next live turn.
        let others: Vec<EngineViewId> = self.views.keys().copied().filter(|other| *other != id).collect();
        for other in others {
            self.deliver_storage_events(other);
        }
        let result = result.map_err(|e| EngineError::JsError(e.to_string()))?;

        Ok(format!("{:?}", result))
    }

    /// WEB-STORAGE-ORIGIN: fire the `storage` events queued for view `id`'s
    /// tab (another tab of its origin changed `localStorage`), then apply
    /// what their listeners wrote.
    pub(crate) fn deliver_storage_events(&mut self, id: EngineViewId) {
        let Some(tab) = self.views.get(&id).map(|v| v.storage_key()) else {
            return;
        };
        if !web_storage::has_events(tab) {
            return;
        }
        let events = web_storage::take_events(tab);
        let Some(bindings) = self.views.get(&id).and_then(|v| v.doc.live_bindings()) else {
            return;
        };
        for event in events {
            if let Err(e) = bindings.dispatch_storage_event(
                event.key.as_deref(),
                event.old_value.as_deref(),
                event.new_value.as_deref(),
                &event.url,
            ) {
                debug!(error = %e, "a storage event did not dispatch");
            }
        }
        if let Err(e) = self.flush_script_dom_writes(id, None) {
            debug!(error = %e, "the storage events' DOM writes did not flush");
        }
    }

    /// Apply what script's DOM writes invalidated (the DOM-bindings pin §3
    /// flush): one relayout for however many writes the script made. Runs
    /// once when script settles; `relayout` rebuilds style and layout in
    /// full, so both `DomDirty` buckets take the same path for now. Returns
    /// whether it laid out.
    ///
    /// `trigger` is what ran the script (a scroll, a timer, an input
    /// event), recorded with the writes as the relayout's cause; `None`
    /// records the writes alone.
    pub(crate) fn flush_script_dom_writes(
        &mut self,
        id: EngineViewId,
        trigger: Option<RelayoutCause>,
    ) -> Result<bool, EngineError> {
        let laid = self.flush_script_dom_writes_and_follow(id, trigger);
        self.drop_forced_tree(id);
        laid
    }

    /// FORCED-LAYOUT-REUSE: a forced layout's tree is for its own task's relayout. What that
    /// relayout did not take goes when the task ends, so nothing that happens between tasks
    /// (a resize, a load, a pointer move) can meet a tree built before it.
    pub(crate) fn drop_forced_tree(&self, id: EngineViewId) {
        if let Some(view) = self.views.get(&id) {
            if view.lay.forced_tree.borrow_mut().take().is_some() {
                forced_reuse::note("miss:task_end");
            }
        }
    }

    /// [`Engine::flush_script_dom_writes`] without the end of the task.
    pub(crate) fn flush_script_dom_writes_and_follow(
        &mut self,
        id: EngineViewId,
        trigger: Option<RelayoutCause>,
    ) -> Result<bool, EngineError> {
        let mut laid = self.flush_script_dom_writes_once(id, trigger.clone(), false)?;
        // Observers report from the layout as it now stands. A callback that
        // changes the page gets one more flush and one more report, bounded.
        for _ in 0..3 {
            let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) else {
                break;
            };
            if bindings.tick_observers() == 0 {
                break;
            }
            // Consuming and re-marking here erased the callback's mutation
            // coverage, forcing even a data attribute through a full layout.
            if bindings.pending_dirty() == DomDirty::Clean {
                break;
            }
            laid |= self.flush_script_dom_writes_once(id, trigger.clone(), true)?;
        }
        // The focused control paints its caret, and focus rules restyle,
        // so a focus script moved is a restyle: a pointer one, which keeps
        // the layout when only paint changed (CH2.E22).
        if self.follow_script_focus(id) {
            if let Some(view) = self.views.get_mut(&id) {
                view.pointer_restyle = true;
            }
            self.relayout(id)?;
            laid = true;
        }
        // A selection script moved is painted again over the same boxes.
        if self.follow_script_selection(id) {
            self.repaint_selection(id);
        }
        self.follow_script_title(id);
        Ok(laid)
    }

    /// Could this write have changed the document's title: it is to a
    /// `<title>` or its text, or it inserted, removed or replaced nodes
    /// with a `<title>` among them. A write that replaced an element's
    /// children says nothing of what was there, so with a title on record
    /// (`had_title`) it counts: finding that title again is a short walk.
    /// A page with no `<title>` is never walked for one.
    pub(crate) fn touches_title(document: Option<&Document>, had_title: bool, record: &rustkit_bindings::MutationRecord) -> bool {
        use rustkit_bindings::MutationKind;
        let Some(document) = document else {
            return false;
        };
        let node = |raw: usize| document.get_node(rustkit_dom::NodeId::new(raw));
        match record.kind {
            MutationKind::Text => node(record.node)
                .is_some_and(|n| n.is_title_element() || n.parent().is_some_and(|p| p.is_title_element())),
            MutationKind::ChildList => {
                let Some(parent) = node(record.node) else {
                    return had_title;
                };
                if parent.is_title_element() {
                    return true;
                }
                match record.child {
                    Some(child) => node(child).map_or(had_title, |child| child.holds_title_element()),
                    None => had_title || parent.holds_title_element(),
                }
            }
            _ => false,
        }
    }

    /// The tab's title follows the document's: when the script that just
    /// settled wrote to the DOM and the document's title is no longer the
    /// one last reported, report it (`EngineEvent::TitleChanged`, the empty
    /// string when the document has none now). Once per settle, however
    /// many writes there were.
    pub(crate) fn follow_script_title(&mut self, id: EngineViewId) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if !std::mem::take(&mut view.doc.title_stale) {
            return;
        }
        #[cfg(test)]
        TITLE_READS.with(|reads| reads.set(reads.get() + 1));
        let Some(title) = view.document.as_ref().map(|document| document.title()) else {
            return;
        };
        if title == view.title {
            return;
        }
        view.title = title.clone();
        let _ = self.event_tx.send(EngineEvent::TitleChanged {
            view_id: id,
            title: title.unwrap_or_default(),
        });
    }

    pub(crate) fn flush_script_dom_writes_once(
        &mut self,
        id: EngineViewId,
        trigger: Option<RelayoutCause>,
        observer: bool,
    ) -> Result<bool, EngineError> {
        let Some(view) = self.views.get_mut(&id) else {
            return Ok(false);
        };
        let Some(bindings) = view.doc.bindings.as_ref() else {
            return Ok(false);
        };
        // Read before the take, which clears it.
        let beyond_layer = bindings.dirty_beyond_animation_layer();
        let unlogged = bindings.dirty_unlogged();
        let dirty = bindings.take_dirty();
        let log = bindings.take_mutation_log();
        let had_title = view.doc.title.is_some();
        if log.full || log.records.iter().any(|record| Self::touches_title(view.doc.document.as_deref(), had_title, record)) {
            view.doc.title_stale = true;
        }
        Self::note_forced_layouts(id, &mut view.doc.relayout_stats, bindings);
        Self::apply_script_control_writes(&mut view.doc.lay.edit_states.borrow_mut(), &mut view.doc.lay.checked_states.borrow_mut(), bindings);
        let max = Self::script_scroll_clamp(view.doc.max_scroll_offset, dirty);
        let scrolled = Self::apply_script_scroll(&mut view.doc.scroll_offset, max, bindings);
        let element_scrolled = std::mem::take(&mut view.doc.lay.element_scrolls.borrow_mut().unpainted);
        let canvas_painted = bindings.take_canvas_painted();
        // LAT2: script's animated-style layer is all that was written (a
        // Web Animations frame): a frame that moves only paint keeps the
        // laid-out boxes. The dirty mark, not the log, decides: some writes
        // dirty the page with no log record (`adoptedStyleSheets`,
        // `attachShadow`, `customElements.define`, a CSS animation control,
        // the embedder's own marks), and the log is checked as well.
        let layer_only = dirty != DomDirty::Clean
            && !beyond_layer
            && !log.full
            && !log.records.is_empty()
            && log
                .records
                .iter()
                .all(|r| r.kind == rustkit_bindings::MutationKind::Style && r.attr.is_none())
            && !element_scrolled
            && !canvas_painted;
        if layer_only && self.paint_animation_frame(id)? {
            if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
                bindings.take_script_mutations();
            }
            if scrolled {
                self.render(id)?;
            }
            return Ok(scrolled);
        }
        let Some(view) = self.views.get_mut(&id) else {
            return Ok(false);
        };
        let Some(bindings) = view.doc.bindings.as_ref() else {
            return Ok(false);
        };
        let mut needs_relayout = dirty != DomDirty::Clean;
        if needs_relayout {
            // A mark with no log record behind it: the set from the log is not the whole.
            let set = if unlogged {
                restyle_invalidation::DirtySet::full("unlogged_mark")
            } else {
                view.dirty_set(&log)
            };
            if set.full.is_none() && set.nodes.is_empty() && view.only_unread_metadata(&log) {
                bindings.take_script_mutations();
                view.doc.last_dirty = Some(set);
                if log.records.iter().any(|r| r.attr.as_deref().is_some_and(|a| a.starts_with("aria-"))) {
                    let generation = &view.doc.lay.aria_generation;
                    generation.set(generation.get().wrapping_add(1));
                }
                // Still apply a simultaneous scroll or canvas paint below.
                needs_relayout = false;
            } else {
                view.doc.pending_dirty = Some(set);
                // Both sets describe this flush's log and must travel together.
                view.doc.pending_identity = identity_roots(&log);
                // Only the relayout consuming these writes needs this flag.
                view.doc.lay.scrolled_in_task.set(scrolled || element_scrolled);
            }
        }
        if !needs_relayout {
            // A canvas that drew is listed again over the same boxes.
            if let Some(source) = ListBuild::for_scroll_or_canvas(element_scrolled, canvas_painted) {
                self.relist_after_element_scroll(id, source);
            }
            // A scroll alone moves what is painted, not the layout.
            if scrolled || element_scrolled || canvas_painted {
                self.render(id)?;
            }
            return Ok(scrolled || element_scrolled);
        }
        debug!(?id, ?dirty, "Script wrote to the DOM; relayout");
        let writes = bindings.take_script_mutations();
        if observer {
            if let Some(trigger) = trigger {
                view.relayout_pending.note(trigger);
            }
            view.relayout_pending.note(RelayoutCause::ObserverCallback);
            view.relayout_pending.note_script(None, writes);
        } else {
            view.relayout_pending.note_script(trigger, writes);
        }
        self.relayout(id).map(|_| true)
    }

    /// Patch only a pure element scroll. A combined canvas write, selection
    /// or hover update needs its own new paint, even at the same offset.
    pub(crate) fn relist_after_element_scroll(&mut self, id: EngineViewId, source: ListBuild) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        let Some(layout) = view.layout.clone() else {
            return;
        };
        let patch = if matches!(source, ListBuild::ElementScroll) && background_patch::eligible(view) {
            let mut scrolls = view.lay.element_scrolls.borrow_mut();
            if scrolls.offsets.len() == 1 {
                let (&node, offset) = scrolls.offsets.iter_mut().next().unwrap();
                view.display_list.as_ref().and_then(|list| list.scroll_panel(&layout, node, offset))
            } else {
                None
            }
        } else {
            None
        };
        let patched = patch.is_some();
        let display_list = if let Some(list) = patch {
            view.lay.spare_paint.borrow_mut().take();
            layout.stamp_sticky_shifts(view.scroll_offset);
            list
        } else {
            stamp_element_scrolls(&layout, &view.lay.element_scrolls);
            layout.stamp_sticky_shifts(view.scroll_offset);
            self.display_list_for(id, &layout, source)
        };
        if let Some(view) = self.views.get_mut(&id) {
            view.display_list = Some(Arc::new(display_list));
            view.animation_list_behind = false;
            view.frame_generation += 1;
            let stats = &mut view.relayout_stats;
            if patched {
                stats.panel_edits = stats.panel_edits.saturating_add(1);
            } else {
                stats.relists = stats.relists.saturating_add(1);
            }
        }
    }

    /// What a script scroll is clamped to when script settles. After DOM
    /// writes the view's maximum is the old document's (a forced layout
    /// told only the bindings the new one), and the relayout that follows
    /// clamps the offset to the new end; so only a clean task clamps here.
    pub(crate) fn script_scroll_clamp(max: (f32, f32), dirty: DomDirty) -> (f32, f32) {
        match dirty {
            DomDirty::Clean => max,
            _ => (f32::INFINITY, f32::INFINITY),
        }
    }

    /// Move the view to where script last scrolled the window, if it did.
    /// The bindings clamp to the maximum they were last told, and the
    /// engine clamps again, so a stale maximum cannot scroll past the end.
    pub(crate) fn apply_script_scroll(
        offset: &mut (f32, f32),
        max: (f32, f32),
        bindings: &DomBindings,
    ) -> bool {
        let Some((x, y)) = bindings.take_scroll_request() else {
            return false;
        };
        let new = (x.clamp(0.0, max.0.max(0.0)), y.clamp(0.0, max.1.max(0.0)));
        let changed = new != *offset;
        *offset = new;
        changed
    }

    /// Script-set control values and checkedness, copied into the view's
    /// edit and checked state, which is what layout paints from.
    pub(crate) fn apply_script_control_writes(
        edit_states: &mut std::collections::HashMap<usize, rustkit_dom::forms::TextEditState>,
        checked_states: &mut std::collections::HashMap<usize, bool>,
        bindings: &DomBindings,
    ) {
        let mut writes = rustkit_bindings::ControlWrites {
            values: bindings.take_value_writes(),
            checked: bindings.take_checked_writes(),
            layer_only: false,
            style_only: false,
            log_since: None,
            probe: Default::default(),
        };
        Self::apply_control_writes(edit_states, checked_states, &mut writes);
    }

    /// [`Engine::apply_script_control_writes`] of writes already taken,
    /// which are drained.
    pub(crate) fn apply_control_writes(
        edit_states: &mut std::collections::HashMap<usize, rustkit_dom::forms::TextEditState>,
        checked_states: &mut std::collections::HashMap<usize, bool>,
        writes: &mut rustkit_bindings::ControlWrites,
    ) {
        // Script-set control values reach layout through edit state, the
        // same path typed text takes.
        for (raw, value) in writes.values.drain(..) {
            match edit_states.get(&raw) {
                // The same value keeps the selection (HTML §4.10.5.4), so a
                // `select()` after it stands.
                Some(state) if state.value() == value => {}
                Some(state) => state.set_value(value),
                None => {
                    let state = rustkit_dom::forms::TextEditState::with_value(value);
                    state.move_to_end(false);
                    edit_states.insert(raw, state);
                }
            }
        }
        // Checkedness is script's; style and paint read this copy.
        for (raw, checked) in writes.checked.drain(..) {
            match checked {
                Some(checked) => checked_states.insert(raw, checked),
                None => checked_states.remove(&raw),
            };
        }
    }

    /// The forced layouts of the script task that just settled: one log
    /// line per task that had any, and the view's running count.
    /// Each line names the most frequent cause, `write:read` (what first
    /// dirtied the layout, and the read that found it stale), every cause
    /// with its count, and the layouts' time (LAT7).
    pub(crate) fn note_forced_layouts(id: EngineViewId, stats: &mut RelayoutStats, bindings: &DomBindings) {
        let report = bindings.take_forced_report();
        if report.count > 0 {
            info!(
                ?id,
                forced_layouts = report.count,
                ms = %format!("{:.1}", report.ms),
                cause = %report.top_cause().unwrap_or_default(),
                causes = %report.causes_field(),
                "Forced layouts in the script task"
            );
            stats.forced_layouts = stats.forced_layouts.saturating_add(report.count);
            stats.forced_ms += report.ms;
        }
        if report.styled > 0 {
            info!(
                ?id,
                forced_styles = report.styled,
                ms = %format!("{:.1}", report.styled_ms),
                "Reads of computed style alone answered from a style-only build (no layout)"
            );
            stats.forced_styles = stats.forced_styles.saturating_add(report.styled);
            stats.forced_style_ms += report.styled_ms;
        }
        if report.framed > 0 {
            debug!(
                ?id,
                forced_frames = report.framed,
                ms = %format!("{:.1}", report.framed_ms),
                "Reads after an animation layer write answered from a frame over the published boxes"
            );
            stats.forced_frames = stats.forced_frames.saturating_add(report.framed);
        }
    }

    /// How a script read of geometry after a DOM write in the same task
    /// lays view `id` out again (forced layout), with what the view's last
    /// layout was built from: the document, its sheets and the viewport.
    /// The build goes through the shared `LayoutCtx`, never the engine, and
    /// nothing is painted: the engine's own relayout follows when script
    /// settles. `None` without a document or a viewport.
    ///
    /// What a forced build leaves behind: like any build it writes the
    /// view's `rule_reads`, `html_clips`, the sheet cache and `RULE_INDEX`
    /// for the DOM as it was at the read. Nothing reads them before the
    /// end-of-task relayout, which rebuilds all of them from the DOM as
    /// script left it; this relies on that relayout always following a
    /// task that wrote. With `RUSTKIT_RETAINED_STYLES=boxes` that relayout
    /// splices the task's writes into the forced build's tree (TREE-REUSE
    /// step (1), `ViewLayout::keep_forced_tree_now`) instead of building
    /// the whole document again.
    pub(crate) fn forced_layout_for(&self, id: EngineViewId) -> Option<rustkit_bindings::ForcedLayout> {
        let view = self.views.get(&id)?;
        let document = view.document.clone()?;
        let building = self.build_view(id);
        let (width, height) = building.viewport?;
        let bounds = (width as u32, height as u32);
        let lctx = self.lctx.clone();
        let lay = view.lay.clone();
        let sheets = view.external_stylesheets.clone();
        let owners = view.external_sheet_owners.clone();
        let javascript_enabled = self.config.javascript_enabled;
        // LAT19: the boxes the view last painted, for a read after a
        // paint-only layer write. Weak: a paint-only frame patches them in
        // place (`Rc::make_mut`), and the closure set after it holds the
        // new ones; a stale handle falls back to a build. Boxes laid out at
        // another size (a resize not painted since) are not a base either:
        // the read takes the full build.
        let published = match (view.layout.as_ref(), view.laid_with.as_ref()) {
            (Some(layout), Some(with)) if with.size == bounds => Some(Rc::downgrade(layout)),
            _ => None,
        };
        // #1057 R1: a full forced build since that paint laid out writes the
        // painted boxes do not show (`style.width` then a read), and cleared
        // the bindings' `since_layout`; a later layer-only read must not be
        // answered from the painted boxes, which would give the old width
        // with the new transform. Until the next publish installs a new
        // closure (and a fresh flag), reads cannot use the painted boxes.
        let built_since_publish = Rc::new(Cell::new(false));
        Some(Rc::new(move |writes: &mut rustkit_bindings::ControlWrites| {
            let restyling = RESTYLE_BUILD.with(|b| b.try_borrow().map_or(true, |b| b.is_some()));
            let memo_held = STYLE_MEMO.with(|m| m.try_borrow_mut().is_err());
            let busy = match (restyling, memo_held) {
                (true, _) => Some("restyle build"),
                (_, true) => Some("style memo"),
                _ => lctx.busy_for_forced_layout(&lay),
            };
            if let Some(busy) = busy {
                debug!(?id, busy, "Forced layout skipped: build state in use");
                return None;
            }
            // REBUILD-AUDIT-READS: a read of computed style alone (`getComputedStyle(el).display`,
            // `innerText`): the build, with what a build reads prepared as below, and no layout
            // pass. Nothing of it is kept for the end-of-task relayout (FORCED-LAYOUT-REUSE keeps
            // laid-out trees only).
            if writes.style_only {
                // A geometry read can already have laid out the task's writes. The painted
                // boxes are stale then, but the forced tree can still supply computed lines
                // while we style just the requested SVG. Check its stamp only on demand.
                let current_layout = || {
                    if !built_since_publish.get() {
                        return if writes.probe.other_write_pending { None } else { published.as_ref()?.upgrade() };
                    }
                    let saved = lay.forced_tree.borrow();
                    let forced = saved.as_ref()?;
                    (forced.reuse_outcome(&lctx, &lay, &document, &building, bounds) == "hit").then(|| forced.tree.clone())
                };
                if let Some(geometry) = svg_content_restyle(&lctx, &lay, &document, &building, current_layout, writes, &sheets, javascript_enabled) {
                    return Some(geometry);
                }
                let started = std::time::Instant::now();
                let baseline = AnimationBaseline::save(&lay);
                built_since_publish.set(true);
                Engine::apply_control_writes(
                    &mut lay.edit_states.borrow_mut(),
                    &mut lay.checked_states.borrow_mut(),
                    writes,
                );
                lctx.install_web_fonts_for(&Engine::font_partition(building.url.as_ref()));
                lctx.cache_svg_paint_styles(&document, Some(&lay), &sheets, &owners, javascript_enabled, building.viewport);
                lctx.svg_paint_transitions(&lay, &document);
                lctx.note_svg_paint(&lay, &document);
                lctx.cache_inline_svgs(&document, Some(&lay));
                let memo_aside = StyleMemoAside::take();
                let styled = lctx.style_document(building.for_build(), &document, &sheets, javascript_enabled);
                drop(memo_aside);
                baseline.restore(&lay);
                let root_element = document.document_element().map(|e| e.id.raw());
                debug!(
                    ?id,
                    read = writes.probe.read,
                    cause = writes.probe.cause,
                    ms = started.elapsed().as_secs_f64() * 1000.0,
                    elements = lay.last_build_elements.get(),
                    "Forced style (no layout)"
                );
                let styled = Rc::new(styled);
                return Some(rustkit_bindings::ForcedGeometry {
                    offset_size: None,
                    source: Box::new(|| (HashMap::new(), HashMap::new())),
                    text_rects: None,
                    hit_tester: None,
                    computed_lines: Some(computed_lines_source(move || Some(styled.clone()), root_element, lay.clone())),
                    max_scroll: (0.0, 0.0),
                    framed: false,
                });
            }
            // LAT22 probe: why this read builds the tree instead of being
            // answered from an animation frame (same decisions as before,
            // the reason kept).
            let why: String = if !writes.layer_only {
                "a write a layout can see is pending".into()
            } else if !writes.values.is_empty() || !writes.checked.is_empty() {
                "a control write is pending".into()
            } else if built_since_publish.get() {
                "a forced build since the last publish".into()
            } else {
                let layout = published.as_ref().and_then(|w| w.upgrade());
                match layout.map(|layout| {
                    let view = building.for_build();
                    forced_animation_frame(&lctx, &lay, &document, &layout, view, bounds)
                }) {
                    Some(Ok(geometry)) => return Some(geometry),
                    Some(Err(why)) => why,
                    None => "no published boxes".into(),
                }
            };
            let started = std::time::Instant::now();
            // LAT19: nothing a forced layout builds is painted, so the
            // animation baseline (what the view painted of each animated
            // element, and the clock it was built at) stays as it was: the
            // frame that follows when script settles compares against it.
            // Re-captured here, the frame found nothing that moved and
            // painted nothing (reddit: no frame for as long as the loop ran).
            let baseline = AnimationBaseline::save(&lay);
            built_since_publish.set(true);
            Engine::apply_control_writes(
                &mut lay.edit_states.borrow_mut(),
                &mut lay.checked_states.borrow_mut(),
                writes,
            );
            lctx.install_web_fonts_for(&Engine::font_partition(building.url.as_ref()));
            lctx.cache_svg_paint_styles(&document, Some(&lay), &sheets, &owners, javascript_enabled, building.viewport);
            lctx.svg_paint_transitions(&lay, &document);
            lctx.note_svg_paint(&lay, &document);
            lctx.cache_inline_svgs(&document, Some(&lay));
            // The load's style memo replays cascades recorded before script
            // wrote: this build neither replays nor records. The memo goes
            // back when the guard drops, also if the build unwinds.
            let memo_aside = StyleMemoAside::take();
            // FORCED-READ: what this build costs, for its log line. The stage timers the build
            // runs under are read before and after it; nothing is taken from them.
            let prepare_ms = started.elapsed().as_secs_f64() * 1000.0;
            let stages_before = relayout_cause::stage_ms_so_far();
            let passes_before = lay.layout_builds.get();
            // TREE-REUSE step (1): in `boxes` mode the build keeps its tree for the end-of-task
            // relayout to splice the task's writes into (`ViewLayout::keep_forced_tree_now`). The
            // guard clears the flag after the build, also if the build unwinds.
            let boxes = retained_styles_mode().keeps_boxes();
            if boxes {
                lay.want_script_unlaid.set(true);
            }
            // A large geometry read after insertion or editing can seed the next
            // localized edit. Keep only one pre-layout tree, in the existing slot.
            // Avoid paying for it on small pages and on unrelated reads.
            let previous = lay.forced_splice_stamp.borrow_mut().take()
                .filter(|_| lay.script_unlaid.borrow().is_some());
            let eligible = forced_reuse::keeps_trees()
                && forced_reuse::animations_refuse(&lay).is_none()
                && lay.container_sizes.borrow().is_empty()
                && !document.has_shadow_roots()
                && !lay.hidden_styles.wanted.get()
                && lay.hidden_styles.svg_wanted.borrow().is_empty()
                && writes.log_since.as_ref().is_some_and(|log| !log.full && !log.records.is_empty());
            // Repeated reads after resizing the same block can rebuild only
            // that subtree. Independent blocks can also keep the rest of the layout.
            let style = writes.log_since.as_ref().filter(|_| eligible).and_then(|log| {
                let [r] = log.records.as_slice() else { return None };
                if r.kind != rustkit_bindings::MutationKind::Style || r.attr.as_deref() != Some("style")
                    || lay.container_rules.get() || lay.cq_units_seen.get()
                {
                    return None;
                }
                let index = lay.rule_reads.borrow();
                let rules = &index.as_ref()?.reads.invalidation;
                if rules.has || rules.attributes.contains_key("style")
                    || lay.attr_reads.borrow().as_ref().as_ref()?.iter().any(|a| a == "style")
                {
                    return None;
                }
                let node = document.get_node(rustkit_dom::NodeId::new(r.node))?;
                if matches!(node.tag_name(), None | Some("html" | "body"))
                    || !rustkit_bindings::inline_size_change(r.old.as_deref(), node.get_attribute("style"))
                    || !matches!(&node.node_type, NodeType::Element { namespace, .. }
                        if namespace.is_empty() || namespace == "http://www.w3.org/1999/xhtml")
                {
                    return None;
                }
                Some(r.node)
            });
            let last_style = lay.last_measured_style.replace(style);
            let resize = style.filter(|_| previous.is_some() || style == last_style);
            let seed = eligible
                && (matches!(writes.probe.cause, "insert" | "text") || resize.is_some())
                && (previous.is_some() || lay.last_build_elements.get() >= 1024);
            let mut append = None;
            let mut base = std::rc::Weak::new();
            let spans = previous.filter(|_| eligible).and_then(|previous| {
                let now = forced_reuse::Stamp::take(&lctx, &lay, &document, &building, bounds);
                match previous.stamp.edits(&now, writes.log_since.as_ref()?)? {
                    forced_reuse::Edit::Append(child) => {
                        let index = lay.rule_reads.borrow();
                        let rules = &index.as_ref()?.reads.invalidation;
                        if rules.positional || rules.has {
                            return None;
                        }
                        append = Some(child);
                    }
                    forced_reuse::Edit::Size(node) if resize != Some(node) => return None,
                    forced_reuse::Edit::Size(_) => base = previous.layout,
                    _ => {}
                }
                Some(previous.spans)
            });
            let splice = spans.is_some();
            *lay.forced_numbering.borrow_mut() = (seed || splice).then(|| forced_reuse::Numbering {
                previous: spans.unwrap_or_default(),
                base,
                append,
                resize,
                terminal: !seed,
                ..Default::default()
            });
            debug!(eligible, seed, splice, "Forced subtree decision");
            let keep_tree = (boxes || seed).then(|| FlagGuard::set(&lay.keep_forced_tree_now));
            // FORCED-SUBTREE-BUILD: in `boxes` mode the build splices the writes since the tree it
            // keeps was built (the last forced build in the task, or the published build) into that
            // tree, when their dirty set is trusted: a log with every write in it, and a set that is
            // not full. Anything else, and any refusal of the splice itself, builds in full.
            if boxes || splice {
                let roots = writes.log_since.take().filter(|log| !log.full).and_then(|log| {
                    let index = lay.rule_reads.borrow();
                    let trees = lay.tree_styles.borrow();
                    let set = restyle_invalidation::DirtySet::compute_in_trees(
                        &log,
                        &document,
                        index.as_deref().map(|ix| &ix.reads.invalidation),
                        Some(&*trees as &dyn restyle_invalidation::TreeIndexes),
                    );
                    if set.full.is_some() || set.nodes.is_empty() {
                        return None;
                    }
                    if let Some(child) = append {
                        return forced_reuse::append_is_local(&document, child, &set).then(|| vec![child]);
                    }
                    if let Some(node) = resize {
                        if set.nodes.len() != 1 || !set.nodes.contains_key(&node) {
                            return None;
                        }
                    }
                    let mut roots: Vec<usize> = set.nodes.keys().copied().collect();
                    roots.sort_unstable();
                    Some(roots)
                });
                *lay.splice_roots.borrow_mut() = roots;
            }
            let build_as = building.for_build();
            let unsettled_before = (lay.container_unsettled.get(), lay.scrollbars_unsettled.get());
            let built = lctx.lay_out_document(
                build_as.clone(),
                None,
                &document,
                &sheets,
                javascript_enabled,
                bounds,
            );
            drop(keep_tree);
            let numbering = lay.forced_numbering.borrow_mut().take();
            let measured = numbering.as_ref().and_then(|n| n.measured);
            lay.splice_roots.borrow_mut().take();
            drop(memo_aside);
            baseline.restore(&lay);
            stamp_element_scrolls(&built, &lay.element_scrolls);
            built.stamp_sticky((bounds.0 as f32, bounds.1 as f32));
            let root_element = document.document_element().map(|e| e.id.raw());
            // As the engine's relayout sets `max_scroll_offset`.
            let content_height = scrollable_bottom(&built, lay.html_clips.get());
            let max_scroll = (0.0, (content_height - bounds.1 as f32).max(0.0));
            let built = Rc::new(built);
            incremental_layout::adopt(&lay, &built);
            // FORCED-LAYOUT-REUSE: the end-of-task relayout paints this tree when nothing this
            // build read has changed by then (`forced_reuse`).
            *lay.forced_tree.borrow_mut() = forced_reuse::keeps_trees().then(|| {
                let stamp = forced_reuse::Stamp::take(&lctx, &lay, &document, &build_as, bounds).unsettled(
                    if lay.container_unsettled.get() != unsettled_before.0 {
                        Some("miss:containers_unsettled")
                    } else if lay.scrollbars_unsettled.get() != unsettled_before.1 {
                        Some("miss:scrollbars_unsettled")
                    } else {
                        None
                    },
                );
                let unchanged_paint = numbering.as_ref().is_some_and(|n| n.unchanged_paint);
                if let Some(numbers) = numbering.filter(|_| seed) {
                    *lay.forced_splice_stamp.borrow_mut() = Some(forced_reuse::SpliceBase {
                        stamp: stamp.clone(), spans: numbers.current, layout: Rc::downgrade(&built),
                    });
                }
                forced_reuse::ForcedTree { tree: built.clone(), stamp, max_scroll_y: max_scroll.1, unchanged_paint }
            });
            let stages = relayout_cause::stage_ms_so_far();
            let cost = ForcedBuildCost {
                took_ms: started.elapsed().as_secs_f64() * 1000.0,
                prepare_ms,
                build_ms: stages.build - stages_before.build,
                layout_ms: stages.layout - stages_before.layout,
                elements: lay.last_build_elements.get(),
                passes: lay.layout_builds.get().saturating_sub(passes_before),
            };
            let (build_sum, layout_sum) = lay.forced_stage_ms.get();
            lay.forced_stage_ms.set((build_sum + cost.build_ms, layout_sum + cost.layout_ms));
            // CAPTURE-SCRIPT-BUDGET: the script that forced this build is charged for it.
            // FORCED-SUBTREE-BUILD: a spliced build styled `cost.elements` but laid out the whole
            // tree, whose boxes are charged at 1/8 of an element each (layout is about an eighth
            // of a full forced build: #2925); a full build's charge is its elements, as before.
            let charged = if measured.is_some() {
                u64::from(cost.elements)
            } else {
                fn element_boxes(b: &LayoutBox) -> u64 {
                    u64::from(b.identity.is_some()) + b.children.iter().map(element_boxes).sum::<u64>()
                }
                let elements = u64::from(cost.elements);
                elements + element_boxes(&built).saturating_sub(elements) / 8
            };
            FORCED_LAYOUT_ELEMENTS.with(|e| e.set(e.get().wrapping_add(charged)));
            forced_read_probe(id, &lay, &document, &writes.probe, &why, &cost);
            debug!(?id, ms = cost.took_ms, local_resize = measured.is_some(), "Forced layout");
            // The geometry is built on the first read that needs it, as
            // `publish_geometry` does: a scrollTo after the write needs only
            // `max_scroll`. Each element's computed style is formatted on
            // its own first read (LAT8).
            let snapshot_of = built.clone();
            let styled = lay.clone();
            let styles_of = built.clone();
            Some(rustkit_bindings::ForcedGeometry {
                offset_size: measured.filter(|(node, _, _)| Some(*node) == writes.probe.read_node)
                    .or_else(|| body_offset_size(&built)),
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
                framed: false,
            })
        }))
    }

    /// Lay the page out again if script's writes dirtied it, and publish the
    /// new geometry and styles to `bindings`, for scripts that run on bindings
    /// held outside the view (the page's own load: `run_page_scripts`). One
    /// layout per call, none when nothing changed.
    pub(crate) fn refresh_layout_for_script(&mut self, id: EngineViewId, bindings: &DomBindings) {
        self.refresh_layout_for_script_task(id, bindings);
        // The end of the script's task (FORCED-LAYOUT-REUSE, `Engine::drop_forced_tree`).
        self.drop_forced_tree(id);
    }

    /// [`Engine::refresh_layout_for_script`] without the end of the task.
    pub(crate) fn refresh_layout_for_script_task(&mut self, id: EngineViewId, bindings: &DomBindings) {
        let unlogged = bindings.dirty_unlogged();
        let dirty = bindings.take_dirty();
        let writes = bindings.take_script_mutations();
        let log = bindings.take_mutation_log();
        let mut element_scrolled = false;
        if let Some(view) = self.views.get_mut(&id) {
            Self::note_forced_layouts(id, &mut view.relayout_stats, bindings);
            Self::apply_script_control_writes(&mut view.lay.edit_states.borrow_mut(), &mut view.lay.checked_states.borrow_mut(), bindings);
            let max = Self::script_scroll_clamp(view.max_scroll_offset, dirty);
            let scrolled = Self::apply_script_scroll(&mut view.scroll_offset, max, bindings);
            element_scrolled = std::mem::take(&mut view.lay.element_scrolls.borrow_mut().unpainted);
            if scrolled || element_scrolled {
                view.lay.scrolled_in_task.set(true);
            }
            if dirty != DomDirty::Clean {
                view.relayout_pending.note_script(None, writes);
                // A mark with no log record behind it: the set from the log is not the whole.
                view.pending_dirty = Some(if unlogged {
                    restyle_invalidation::DirtySet::full("unlogged_mark")
                } else {
                    view.dirty_set(&log)
                });
                // With `pending_dirty`: merge both or neither (see the flush above).
                view.pending_identity = identity_roots(&log);
            }
        }
        let canvas_painted = bindings.take_canvas_painted();
        if dirty == DomDirty::Clean {
            if let Some(source) = ListBuild::for_scroll_or_canvas(element_scrolled, canvas_painted) {
                self.relist_after_element_scroll(id, source);
            }
            return;
        }
        let started = std::time::Instant::now();
        if let Err(e) = self.relayout(id) {
            warn!(?id, ?e, "Relayout between lifecycle steps failed");
            return;
        }
        if let Some(view) = self.views.get(&id) {
            if let Some(layout) = view.layout.as_ref() {
                publish_geometry(bindings, layout, root_element_id(view), view.lay.clone());
            }
            bindings.set_scroll_state(view.scroll_offset, view.max_scroll_offset);
        }
        bindings.set_forced_layout(self.forced_layout_for(id));
        bindings.tick_observers();
        info!(?id, elapsed_ms = started.elapsed().as_millis() as u64, "Relaid out for script");
    }
}

/// One Storage operation from a document's script (`DomBindings::set_web_storage`).
pub(crate) fn storage_call(
    tab: u64,
    origin: &str,
    url: &str,
    area: &str,
    op: &str,
    key: Option<String>,
    value: Option<String>,
) -> rustkit_js::JsValue {
    use rustkit_js::JsValue;
    let area = match area {
        "local" => web_storage::Area::Local,
        "session" => web_storage::Area::Session,
        _ => return JsValue::Undefined,
    };
    match web_storage::call(area, tab, origin, url, op, key.as_deref(), value.as_deref()) {
        Err(()) => JsValue::Boolean(false),
        Ok(web_storage::Answer::Value(v)) => v.map_or(JsValue::Null, JsValue::String),
        Ok(web_storage::Answer::Length(n)) => JsValue::Number(n as f64),
        Ok(web_storage::Answer::Keys(keys)) => JsValue::String(serde_json::to_string(&keys).unwrap_or_default()),
        Ok(web_storage::Answer::Done) => JsValue::Boolean(true),
    }
}
