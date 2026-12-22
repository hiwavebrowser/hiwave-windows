use super::*;

impl Engine {
    /// Record why the next relayout of `id` happens. Causes noted before one
    /// relayout accumulate: the first is kept, and each kind is counted.
    /// Diagnostics only: noting never lays anything out.
    pub fn note_relayout_cause(&mut self, id: EngineViewId, cause: RelayoutCause) {
        if let Some(view) = self.views.get_mut(&id) {
            view.relayout_pending.note(cause);
        }
    }

    /// [`Engine::relayout`] with its cause.
    pub fn relayout_for(
        &mut self,
        id: EngineViewId,
        cause: RelayoutCause,
    ) -> Result<(), EngineError> {
        self.note_relayout_cause(id, cause);
        self.relayout(id)
    }

    /// The view's relayouts since its current document was committed, by
    /// cause.
    pub fn relayout_stats(&self, id: EngineViewId) -> Option<&RelayoutStats> {
        self.views.get(&id).map(|v| &v.relayout_stats)
    }

    /// Re-layout a view.
    #[tracing::instrument(skip(self), fields(view_id = ?id))]
    /// Rebuild layout and repaint a view.
    ///
    /// Public so the shell can refresh after an edit changes a form
    /// control's value — the value lives in engine-side edit state, so
    /// nothing else would trigger a rebuild.
    ///
    /// Logs one `relayout cause=...` line with what was noted since the
    /// last relayout (see [`Engine::note_relayout_cause`]); nothing noted
    /// is `other(unattributed)`.
    pub fn relayout(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        let _span = tracing::info_span!("relayout", ?id).entered();
        let _hold = wgate::hold("relayout");
        let started = std::time::Instant::now();

        // A pending pointer restyle is covered by this build, whoever asked.
        let mut pointer_restyle = None;
        let mut dirty = None;
        let mut identity = Vec::new();
        let mut causes = match self.views.get_mut(&id) {
            Some(view) => {
                view.restyle_only = view.pointer_restyle && view.relayout_pending.is_empty();
                pointer_restyle = view.pointer_restyle.then_some(view.restyle_only);
                dirty = view.pending_dirty.take();
                identity = std::mem::take(&mut view.pending_identity);
                if view.pointer_restyle {
                    view.relayout_pending.note(RelayoutCause::HoverOrFocus);
                }
                std::mem::take(&mut view.relayout_pending)
            }
            None => PendingCauses::default(),
        };
        if causes.is_empty() {
            causes.note(RelayoutCause::Other("unattributed"));
        }
        rustkit_flight::fr_event!(RelayoutStart, id.0, causes.counts.iter().count(), causes.counts.iter().next().map_or("", |(kind, _)| kind));
        let _flight_end = FlightEndOnDrop(rustkit_flight::Kind::RelayoutEnd, id.0, started);
        relayout_cause::set_last_build_reused_tree(false);
        relayout_cause::take_stage_ms();

        // Script's pause/play/cancel/finish of CSS animations are taken by
        // the build itself (`LayoutCtx::with_building`), so a forced
        // layout sees them too.

        // The builds' sheet and custom-property extraction (LAT1): outside
        // `build_ms`, so the line names it.
        let extract_before = SheetExtract::totals().extract_us;
        // INC5 stage 2: script writes whose dirty set restyles nothing and
        // changes no box (`data-*`/`aria-*` no selector reads) leave the box
        // tree as it was: the build may be skipped. Only for relayouts that
        // script writes alone asked for.
        if incremental_layout::mode() != incremental_layout::Mode::Off {
            let only_script = !causes.counts.is_empty()
                && causes
                    .counts
                    .iter()
                    .all(|(kind, _)| matches!(kind, "script_mutation" | "timer" | "scroll" | "observer_callback"));
            let nothing_dirty = dirty.as_ref().is_some_and(|d| d.full.is_none() && d.nodes.is_empty());
            if let Some(view) = self.views.get(&id) {
                view.lay
                    .incremental_skip_build
                    .set(only_script && nothing_dirty && pointer_restyle.is_none());
            }
        }
        // LPF1: script writes that marked their elements for a new style and paint only (no box,
        // no layout, no subtree or sibling restyle) may build those elements alone.
        let cooling = self.views.get(&id).is_some_and(|view| {
            let left = view.lay.script_cooldown.get();
            // The cooldown's last relayout keeps its tree, for the attempt after it (LPF3: a
            // `no kept tree` miss followed every cooldown).
            if left == 1 {
                view.lay.want_script_unlaid.set(true);
            }
            if left > 0 {
                view.lay.script_cooldown.set(left - 1);
            }
            left > 0
        });
        // The one trust check (R1): everything that happened in the task is in the set the short
        // path trusts. The set is from the log, so a mark with no log record made it full
        // (`unlogged_mark`); a scroll in the task is not in it; and every cause is a script one.
        let scrolled_in_task = self
            .views
            .get(&id)
            .is_some_and(|view| view.lay.scrolled_in_task.replace(false));
        // FORCED-LAYOUT-REUSE: only a relayout that a script's own writes asked for may paint the
        // tree the task's forced layout built. A native scroll is already applied
        // before listeners run. Any further scroll in the task still refuses reuse.
        if let Some(view) = self.views.get(&id) {
            if view.lay.forced_tree.borrow().is_some() {
                let script_only = !causes.counts.is_empty()
                    && causes
                        .counts
                        .iter()
                        .all(|(kind, _)| matches!(kind, "script_mutation" | "timer" | "observer_callback" | "input" | "scroll"));
                let refused = if pointer_restyle.is_some() {
                    Some("miss:pointer_restyle")
                } else if scrolled_in_task {
                    Some("miss:scrolled")
                } else if !script_only {
                    Some("miss:cause")
                } else {
                    None
                };
                if let Some(why) = refused {
                    view.lay.forced_tree.borrow_mut().take();
                    forced_reuse::note(why);
                }
            }
        }
        let mut script_note = "-".to_string();
        // REG-TRANS-FASTPATH: an animation frame whose registered custom property transitions
        // took no paint-only frame names the elements that animate; a relayout the animations
        // alone asked for restyles only those (and what is under them) on the same short path.
        let animation_roots = self
            .views
            .get(&id)
            .and_then(|view| view.lay.animation_roots.borrow_mut().take())
            .filter(|_| {
                !causes.counts.is_empty()
                    && causes.counts.iter().all(|(kind, _)| kind == "animation")
                    && causes.mutations.is_empty()
                    && dirty.as_ref().is_none_or(|d| d.full.is_none() && d.nodes.is_empty())
                    && !scrolled_in_task
            });
        if let (true, Some(roots)) =
            (script_restyle_enabled() && pointer_restyle.is_none() && !cooling, animation_roots)
        {
            if let Some(view) = self.views.get(&id) {
                view.lay.script_idle.set(0);
                *view.lay.script_roots.borrow_mut() = Some(roots);
            }
        } else if script_restyle_enabled() && pointer_restyle.is_none() && !cooling {
            match script_restyle_roots(&causes, dirty.as_ref(), scrolled_in_task) {
                Ok((roots, declared)) => {
                    if let Some(view) = self.views.get(&id) {
                        view.lay.script_idle.set(0);
                        view.lay.script_roots_declared.set(declared);
                        *view.lay.script_roots.borrow_mut() = Some(roots);
                    }
                }
                Err(why) => {
                    script_note = format!("refused:{why}");
                    // No script paint write in a row of relayouts: the kept tree is let go.
                    if let Some(view) = self.views.get(&id) {
                        // A measured edit still uses the same retained tree. Counting
                        // it as idle evicted that tree on every frame after the eighth.
                        let measured = view.lay.forced_tree.borrow().is_some()
                            && view.lay.forced_splice_stamp.borrow().is_some();
                        let idle = if measured { 0 } else { view.lay.script_idle.get().saturating_add(1) };
                        view.lay.script_idle.set(idle);
                        if idle >= SCRIPT_RESTYLE_IDLE {
                            view.lay.want_script_unlaid.set(false);
                            view.lay.script_unlaid.borrow_mut().take();
                            view.lay.forced_splice_stamp.borrow_mut().take();
                            // ... and the run of misses has ended (LPF3).
                            view.lay.script_last_cooldown.set(None);
                        }
                    }
                }
            }
        } else if cooling {
            script_note = "cooling".to_string();
        }
        let tried = self.views.get(&id).is_some_and(|view| {
            view.lay.script_roots.borrow().is_some() && view.lay.forced_tree.borrow().is_none()
        });
        let retained = self.enter_retained_styles(id, &causes, dirty.as_ref());
        // PR 3: a relayout whose styles were kept may splice what its writes built into the
        // kept box tree; every full build keeps its tree for the next.
        if let Some(view) = self.views.get(&id) {
            let boxes = retained_styles_mode().keeps_boxes();
            if boxes {
                view.lay.want_script_unlaid.set(true);
            }
            let trusted = retained && STYLE_MEMO.with(|m| m.borrow().as_ref().is_some_and(|memo| memo.key.is_some()));
            *view.lay.splice_roots.borrow_mut() = match (boxes && trusted, dirty.as_ref()) {
                (true, Some(dirty)) if !dirty.nodes.is_empty() => {
                    let mut roots: Vec<usize> = dirty.nodes.keys().copied().collect();
                    roots.sort_unstable();
                    Some(roots)
                }
                _ => None,
            };
            // MM-COUNT-CHANGE-FRAMES: with the retained styles off, writes that change style and
            // paint only (the ones the short path takes) may still build just the written elements
            // and splice them into the kept box tree, so a box that comes or goes (a tile shown
            // with `display`) does not restyle every element of the page.
            // A sheet that names `:indeterminate` or `:default` makes one control's write restyle
            // its radio group and form, which the written elements alone do not say.
            let form_state = view.lay.rule_reads.borrow().as_ref().is_some_and(|index| {
                let pseudos = &index.reads.invalidation.pseudos;
                pseudos.contains_key("indeterminate") || pseudos.contains_key("default")
            });
            if !boxes && !form_state && script_restyle_enabled() && script_splice_mode() != ScriptSplice::Off {
                if let Ok((roots, false)) = script_restyle_roots(&causes, dirty.as_ref(), scrolled_in_task) {
                    *view.lay.splice_roots.borrow_mut() = Some(roots);
                    view.lay.want_script_unlaid.set(true);
                    SCRIPT_SPLICE_ACTIVE.with(|a| a.set(true));
                }
            }
            *view.lay.splice_identity.borrow_mut() = std::mem::take(&mut identity);
        }
        let layout_skipped = self.relayout_uncounted(id);
        SCRIPT_SPLICE_ACTIVE.with(|a| a.set(false));
        if let Some(view) = self.views.get(&id) {
            view.lay.splice_roots.borrow_mut().take();
            view.lay.splice_identity.borrow_mut().clear();
        }
        self.leave_retained_styles(id, retained);
        let mut script_walked = None;
        if let Some(view) = self.views.get(&id) {
            view.lay.incremental_skip_build.set(false);
            view.lay.script_roots.borrow_mut().take();
            script_walked = view.lay.script_walked.take();
        }
        if tried {
            script_note = match script_walked {
                Some(walked) => format!("hit:walked={walked}"),
                None => format!("miss:{}", LAST_RESTYLE_MISS.with(|why| why.borrow().clone()).replace(' ', "_")),
            };
        }
        let layout_skipped = layout_skipped?;
        // A drop-down whose select left the document, lost the focus or
        // was disabled closes (Chrome).
        self.close_stale_select_popup(id);

        let took_ms = started.elapsed().as_secs_f64() * 1000.0;
        let extract_ms = SheetExtract::totals().extract_us.saturating_sub(extract_before) as f64 / 1000.0;
        let stages = relayout_cause::take_stage_ms();
        let tree_reused = relayout_cause::last_build_reused_tree();
        // What an incremental restyle would have done (PR 1: logged only).
        // No script-write set: an animation frame that needed a layout says
        // so (LAT14); anything else nobody computed a set for.
        let dirty = dirty.unwrap_or_else(|| {
            restyle_invalidation::DirtySet::full(if causes.counts.get("animation") > 0 {
                "animation"
            } else {
                "no_dom_record"
            })
        });
        let mut would = format!("dirty_nodes={} would_path={}", dirty.nodes.len(), dirty.would_path());
        if let Some(view) = self.views.get(&id) {
            if view.lay.background_patches.get() != view.relayout_stats.background_patches {
                would.push_str(" paint_patch=background");
            }
            if view.lay.block_resizes.get() != view.relayout_stats.block_resizes {
                would.push_str(" local_resize=true");
            }
        }
        // RETAINED-STYLES-SPLICE: what the kept-boxes splice did, in `boxes` modes.
        if retained_styles_mode().keeps_boxes() {
            let outcome = SPLICE_OUTCOME.with(|o| std::mem::take(&mut *o.borrow_mut()));
            would.push_str(&format!(" splice={}", if outcome.is_empty() { "-" } else { outcome.as_str() }));
        }
        if let Some(reason) = dirty.full {
            would.push_str(&format!(" full_reason={reason}"));
        }
        if let Some(write) = &dirty.root_write {
            would.push_str(&format!(" root_write={write}"));
            if let Some(path) = dirty.full_path {
                would.push_str(&format!(" full_path={path}"));
            }
        }
        // INC5: what the incremental layout path did with this relayout.
        if incremental_layout::mode() != incremental_layout::Mode::Off {
            if let Some(view) = self.views.get(&id) {
                would.push_str(&format!(" inc_layout={}", view.lay.incremental_stats.borrow().last));
            }
        }
        // Why a pending pointer restyle took the full path.
        match pointer_restyle {
            Some(true) if !layout_skipped => {
                let why = LAST_RESTYLE_MISS.with(|why| why.borrow().clone());
                would.push_str(&format!(" restyle_miss={why:?}"));
            }
            Some(false) => would.push_str(" restyle_miss=\"not tried\""),
            _ => {}
        }
        // LAT14: why an animation frame took the full path (the live log
        // runs at info; the frame's own line is debug).
        if causes.counts.get("animation") > 0 {
            let why = LAST_ANIMATION_MISS.with(|why| std::mem::take(&mut *why.borrow_mut()));
            if !why.is_empty() {
                would.push_str(&format!(" anim_miss={why:?}"));
            }
        }
        let kind = causes.first.as_ref().map_or("unknown", RelayoutCause::kind);
        let reuse = forced_reuse::take_last();
        wgate::note_relayout(wgate::RelayoutCost {
            cause: kind, ms: took_ms, dirty_nodes: dirty.nodes.len(),
            full_reason: dirty.full, skipped: layout_skipped, reuse,
        });
        let detail = if self.presenter.is_none() {
            self.views.get(&id).and_then(|v| {
                relayout_cause::detail(
                    &v.lay.relayout_log,
                    kind,
                    std::time::Instant::now(),
                    relayout_cause::is_slow(took_ms, stages.build),
                )
            })
        } else {
            Some(0)
        };
        if let Some(omitted) = detail {
            let cause = causes
                .first
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            info!(
                ?id,
                "relayout cause={} causes={} mutations={} tree_reused={} took_ms={:.1} {} svg_markups={} svg_keys={} extract_ms={:.1} layout_skipped={} {} script_restyle={} forced_reuse={} omitted={}",
                cause,
                causes.counts,
                causes.mutations,
                tree_reused,
                took_ms,
                stages,
                stages.svg_markups,
                stages.svg_keys,
                extract_ms,
                layout_skipped,
                would,
                script_note,
                reuse,
                omitted
            );
        }
        if let Some(view) = self.views.get_mut(&id) {
            view.last_dirty = Some(dirty);
            view.relayout_stats.record(&causes, tree_reused, took_ms);
            view.relayout_stats.last_build_ms = stages.build;
            view.relayout_stats.last_svg_ms = stages.svg;
            view.relayout_stats.last_svg_markups = stages.svg_markups;
            view.relayout_stats.last_svg_keys = stages.svg_keys;
            view.relayout_stats.last_layout_ms = stages.layout;
            view.relayout_stats.block_resizes = view.lay.block_resizes.get();
            view.relayout_stats.background_patches = view.lay.background_patches.get();
            view.inspector.relayout(causes.first.as_ref(), took_ms);
            if layout_skipped {
                view.relayout_stats.layouts_skipped =
                    view.relayout_stats.layouts_skipped.saturating_add(1);
            }
            if let Some(walked) = script_walked {
                view.relayout_stats.script_restyles = view.relayout_stats.script_restyles.saturating_add(1);
                view.relayout_stats.last_restyle_walked = walked;
            }
        }
        Ok(())
    }

    /// The relayout itself: build, lay out, paint. Returns whether the
    /// layout pass was skipped (the build changed only what is painted).
    /// TREE-REUSE (a): put the view's retained styles where this relayout's build replays them
    /// (`STYLE_MEMO`), with every element the script writes reached marked stale. They are kept
    /// only across a relayout that script writes alone asked for and whose writes the dirty set
    /// covers (`DirtySet::full` is none), with the same script-set control state; any other
    /// relayout starts them over (the build records). True when they were put in place, for
    /// [`Engine::leave_retained_styles`].
    pub(crate) fn enter_retained_styles(
        &mut self,
        id: EngineViewId,
        causes: &PendingCauses,
        dirty: Option<&restyle_invalidation::DirtySet>,
    ) -> bool {
        let mode = retained_styles_mode();
        let Some(view) = self.views.get_mut(&id) else {
            return false;
        };
        if mode == RetainedStyles::Off {
            view.retained_styles = None;
            return false;
        }
        // A load's memo span is armed: its builds use that memo.
        if STYLE_MEMO.with(|m| m.borrow().is_some()) {
            return false;
        }
        let controls = retained_controls_fingerprint(&view.lay);
        let mut memo = view
            .retained_styles
            .take()
            .unwrap_or_else(|| StyleMemo::retained(mode.verifies()));
        memo.verify = mode.verifies();
        let trusted = memo.key.is_some()
            && memo.controls == controls
            && dirty.is_some_and(|d| d.full.is_none())
            && !causes.counts.is_empty()
            && causes
                .counts
                .iter()
                .all(|(kind, _)| matches!(kind, "script_mutation" | "timer" | "observer_callback"));
        // A stretch with no script relayouts: let the styles go, and record none.
        memo.untrusted_run = if trusted { 0 } else { memo.untrusted_run + 1 };
        let script_caused = causes
            .counts
            .iter()
            .any(|(kind, _)| matches!(kind, "script_mutation" | "timer" | "observer_callback"));
        if memo.untrusted_run > RETAINED_IDLE && !script_caused {
            let run = memo.untrusted_run;
            let mut idle = StyleMemo::retained(memo.verify);
            idle.untrusted_run = run;
            view.retained_styles = Some(idle);
            return false;
        }
        match (trusted, dirty, view.document.clone()) {
            (true, Some(dirty), Some(document)) => {
                for (&raw, &bits) in &dirty.nodes {
                    let Some(node) = document.get_node(rustkit_dom::NodeId::new(raw)) else {
                        continue;
                    };
                    memo.stale.insert(node.id);
                    if bits & (restyle_invalidation::SUBTREE_STYLE | restyle_invalidation::BOX) != 0 {
                        let mut under = node.children();
                        while let Some(child) = under.pop() {
                            memo.stale.insert(child.id);
                            under.extend(child.children());
                        }
                    }
                }
            }
            _ => {
                memo.key = None;
                memo.styles.clear();
                memo.pseudos.clear();
                memo.stale.clear();
            }
        }
        memo.controls = controls;
        STYLE_MEMO.with(|m| *m.borrow_mut() = Some(memo));
        true
    }

    /// Keep the styles [`Engine::enter_retained_styles`] put in place for the view's next relayout.
    pub(crate) fn leave_retained_styles(&mut self, id: EngineViewId, entered: bool) {
        if !entered {
            return;
        }
        let Some(mut memo) = STYLE_MEMO.with(|m| m.borrow_mut().take()) else {
            return;
        };
        memo.in_build = None;
        if let Some(view) = self.views.get_mut(&id) {
            view.retained_styles = Some(memo);
        }
    }

    pub(crate) fn relayout_uncounted(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        // This build reads the hovered and pressed chains as they are now.
        let mut restyle_only = false;
        // FORCED-LAYOUT-REUSE: the task's forced layout's tree is this relayout's to take or drop.
        let mut forced = None;
        // Any intervening publication (including a short path) retires
        // the references to the previous frame's styles.
        let mut root_styles = None;
        if let Some(view) = self.views.get_mut(&id) {
            root_styles = view.lay.root_styles.borrow_mut().take();
            view.pointer_restyle = false;
            restyle_only = std::mem::take(&mut view.restyle_only);
            forced = view.lay.forced_tree.borrow_mut().take();
            if forced.is_some() {
                forced_reuse::note("miss:short_path");
            }
        }
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;

        // Text measurement below resolves family names; make THIS view's
        // declared faces the ones that resolve.
        self.install_web_fonts(id);

        let document = view
            .document
            .as_ref()
            .ok_or(EngineError::RenderError("No document".into()))?
            .clone();

        // Get view bounds (from headless_bounds if headless, otherwise from viewhost)
        let bounds = if let Some(headless_bounds) = view.headless_bounds {
            headless_bounds
        } else {
            self.presenter
                .as_mut()
                .unwrap()
                .host_bounds(view.viewhost_id)?
        };

        debug!(
            ?id,
            width = bounds.width,
            height = bounds.height,
            "Performing layout"
        );

        // Inline <svg> subtrees parse into svg_cache before the tree build,
        // which only looks the documents up; the author paint declarations
        // go first, since they are part of the markup that is parsed.
        {
            let _svg = relayout_cause::time_stage(relayout_cause::Stage::Svg);
            self.cache_svg_paint_styles(&document, id, Some((bounds.width as f32, bounds.height as f32)));
            self.lctx.cache_inline_svgs(&document, self.views.get(&id).map(|v| &*v.lay));
        }

        // Get external stylesheets from view state
        let external_stylesheets = self
            .views
            .get(&id)
            .map(|v| v.external_stylesheets.clone())
            .unwrap_or_default();

        // A pointer restyle that changed only what is painted keeps the
        // laid-out tree, and builds no more of the page than the elements
        // that gained or lost the pseudo-class.
        if restyle_only
            && self.repaint_restyled(id, &document, &external_stylesheets, (bounds.width, bounds.height))?
        {
            return Ok(true);
        }
        // LPF1: script writes that change only paint build only the written elements.
        let script_roots = self.views.get(&id).and_then(|view| view.lay.script_roots.borrow_mut().take());
        let root_styles = root_styles.filter(|_| script_roots.as_deref().is_some_and(|roots| {
            self.views.get(&id).is_some_and(|v| v.lay.script_roots_declared.get())
                && document.document_element().is_some_and(|html| roots == [html.id.raw()])
        }));
        // A synchronous read already built the mutated document. A
        // speculative paint build here would overwrite last_build_elements
        // with a partial count and prevent the next measured edit from
        // retaining a large tree. Validate the forced tree first instead.
        if let Some(written) = script_roots.filter(|_| forced.is_none()) {
            if self.repaint_script_restyled(id, &document, &external_stylesheets, (bounds.width, bounds.height), written)? {
                return Ok(true);
            }
        }

        let javascript_enabled = self.config.javascript_enabled;
        // INC5 stage 2: the incremental path takes the published tree back
        // without a copy when nothing else holds it; the view's own handle
        // goes first (the bindings hold theirs weakly).
        if incremental_layout::mode() != incremental_layout::Mode::Off {
            if let Some(view) = self.views.get_mut(&id) {
                view.layout = None;
            }
        }
        // FORCED-LAYOUT-REUSE: the tree the task's last forced layout built, when nothing that
        // build read has changed since (`forced_reuse`).
        let reuse = forced.and_then(|forced| {
            let building = self.build_view(id);
            let view = self.views.get(&id)?;
            let outcome = forced.reuse_outcome(&self.lctx, &view.lay, &document, &building, (bounds.width, bounds.height));
            forced_reuse::note(outcome);
            (outcome == "hit").then_some(forced)
        });
        let mut repainted = false;
        let mut measured_scroll = None;
        let mut retained_list = None;
        let root_box: Rc<LayoutBox> = match reuse {
            Some(forced) if !forced_reuse::verifies() => {
                if let Some(view) = self.views.get(&id) {
                    if forced.unchanged_paint && background_patch::eligible(view) {
                        retained_list = view.display_list.as_ref().filter(|list| list.patchable_paint()).cloned();
                    }
                    view.lay.forced_reuses.set(view.lay.forced_reuses.get() + 1);
                    // As the build this stands for would have (`LayoutCtx::with_building`): the
                    // clock it was built at. Nothing animates, so nothing was captured.
                    let mut anims = view.lay.animations.borrow_mut();
                    anims.last_build_clock = Some(anims.clock_ms);
                }
                // The geometry read already stamped the element offsets and sticky
                // constraints and measured the document. The stamp covers the viewport
                // and element scroll generation. Window scroll can still have changed.
                measured_scroll = Some(forced.max_scroll_y);
                forced.tree
            }
            reuse => {
                // LPF1: this build is the one the view publishes, so it is the one kept for script
                // paint writes (when they asked for it). The guard clears the flag after the
                // build, also if the build unwinds.
                let retaining = self.views.get(&id).map(|view| view.lay.clone());
                let retain = retaining.as_ref().map(|lay| FlagGuard::set(&lay.retain_script_unlaid_now));
                // A whole-page paint miss already saves a pre-layout tree.
                // Record its inputs and element spans so the next geometry
                // read can use it without another snapshot of the page.
                let building = self.build_view(id);
                let tracking = retaining.as_ref().filter(|lay| {
                    lay.want_script_unlaid.get() && lay.last_build_elements.get() >= 1024
                        && forced_reuse::keeps_trees() && !document.has_shadow_roots()
                        && forced_reuse::animations_refuse(lay).is_none()
                });
                let before = tracking.map(|lay| {
                    *lay.forced_numbering.borrow_mut() = Some(Default::default());
                    (lay.container_unsettled.get(), lay.scrollbars_unsettled.get())
                });
                let styles = root_restyle::Publication::begin(
                    &self.lctx, &building, &document, (bounds.width, bounds.height), root_styles,
                );
                let prior = styles.as_ref().filter(|p| p.can_repaint()).and_then(|_| {
                    let layout = self.views.get_mut(&id)?.layout.take()?;
                    Rc::try_unwrap(layout).ok()
                });
                let built = self.lctx.lay_out_document(
                    building.clone(),
                    prior,
                    &document,
                    &external_stylesheets,
                    javascript_enabled,
                    (bounds.width, bounds.height),
                );
                repainted = retaining.as_ref().is_some_and(|lay| lay.script_walked.get().is_some());
                drop(styles);
                let built = Rc::new(built);
                if let Some(lay) = tracking {
                    let numbers = lay.forced_numbering.borrow_mut().take();
                    if before == Some((lay.container_unsettled.get(), lay.scrollbars_unsettled.get()))
                        && forced_reuse::animations_refuse(lay).is_none() && lay.script_unlaid.borrow().is_some()
                    {
                        let stamp = forced_reuse::Stamp::take(&self.lctx, lay, &document, &building, (bounds.width, bounds.height));
                        *lay.forced_splice_stamp.borrow_mut() = numbers.map(|n| forced_reuse::SpliceBase {
                            stamp, spans: n.current, layout: Rc::downgrade(&built),
                        });
                    }
                }
                drop(retain);
                // Verify: the tree that would have been painted, against the full build.
                if let (Some(kept), Some(view)) = (reuse, self.views.get(&id)) {
                    stamp_element_scrolls(&built, &view.lay.element_scrolls);
                    built.stamp_sticky((bounds.width as f32, bounds.height as f32));
                    match first_box_difference(&kept.tree, &built, &mut Vec::new()) {
                        None => forced_reuse::note("verify:same"),
                        Some(difference) => {
                            forced_reuse::note("verify:differs");
                            forced_reuse::note_difference();
                            tracing::error!(%difference, "Forced layout reuse: the forced tree differs from a full build");
                            #[cfg(test)]
                            if incremental_layout::panic_on_mismatch() {
                                panic!("forced layout reuse verify: {difference}");
                            }
                        }
                    }
                }
                built
            }
        };

        // Debug: log the layout box tree AFTER layout
        fn debug_layout_box(box_: &LayoutBox, depth: usize) {
            if depth > 5 {
                return;
            } // Limit depth
            let indent = "  ".repeat(depth);
            let bg = box_.style.background_color;
            let dims = &box_.dimensions;
            tracing::debug!(
                "{}[{:?}] bg=rgba({},{},{},{:.1}) dims=({:.0}x{:.0} @ {:.0},{:.0}) children={}",
                indent,
                box_.box_type,
                bg.r,
                bg.g,
                bg.b,
                bg.a,
                dims.content.width,
                dims.content.height,
                dims.content.x,
                dims.content.y,
                box_.children.len()
            );
            for child in &box_.children {
                debug_layout_box(child, depth + 1);
            }
        }
        if tracing::enabled!(tracing::Level::DEBUG) {
            debug_layout_box(&root_box, 0);
        }

        // Element scroll offsets carry over to the new boxes, clamped to them.
        if let Some(view) = self.views.get(&id) {
            if measured_scroll.is_none() {
                stamp_element_scrolls(&root_box, &view.lay.element_scrolls);
                root_box.stamp_sticky((bounds.width as f32, bounds.height as f32));
            }
            root_box.stamp_sticky_shifts(view.scroll_offset);
        }

        // Which boxes hold something outside their own box is found again
        // at the next hit test (`LayoutBox::forget_hit_overflow`). Before the
        // display list: the paint orders it keeps for the hit test belong to
        // the generation this starts.
        root_box.forget_hit_overflow();

        // A geometry-only change still publishes a new hit-test tree.
        // An empty block that painted nothing before or after needs no new commands.
        let reused_list = retained_list.is_some();
        let display_list = retained_list.unwrap_or_else(|| Arc::new(self.display_list_for(id, &root_box, ListBuild::Layout)));

        debug!(
            ?id,
            num_commands = display_list.commands.len(),
            "Generated display list"
        );

        // Debug: log first 10 display commands
        for (i, cmd) in display_list.commands.iter().take(10).enumerate() {
            trace!("DisplayCmd[{}]: {:?}", i, cmd);
        }

        // Update max scroll offset based on content size
        let max_scroll_y = measured_scroll.unwrap_or_else(|| {
            let html_clips = self.views.get(&id).is_some_and(|v| v.lay.html_clips.get());
            (scrollable_bottom(&root_box, html_clips) - bounds.height as f32).max(0.0)
        });

        // Store
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        view.held_fixed = Some(root_box.held_fixed_paths());
        view.layout = Some(root_box);
        if let Some(layout) = view.layout.as_ref() {
            incremental_layout::adopt(&view.lay, layout);
        }
        view.doc.laid_with = Some(LaidWith {
            hover: view.doc.lay.hover_chain.borrow().clone(),
            active: view.doc.lay.active_chain.borrow().clone(),
            focused: view.doc.lay.focused_node.get().map(|node| node.raw()),
            focus_chain: view.doc.lay.focus_chain.borrow().clone(),
            focus_visible: view.doc.lay.focus_visible.get(),
            size: (bounds.width, bounds.height),
        });
        // Script reads of geometry (getBoundingClientRect, offsetWidth, ...)
        // answer from this layout, measured on the first read.
        if let (Some(bindings), Some(layout)) = (view.live_bindings(), view.layout.as_ref()) {
            let _snapshot_time = time_stage(Stage::Snapshot);
            publish_geometry(bindings, layout, root_element_id(view), view.lay.clone());
        }
        view.display_list = Some(display_list);
        if reused_list {
            view.relayout_stats.lists_reused += 1;
            view.lay.spare_paint.borrow_mut().take();
        }
        view.animation_list_behind = false;
        view.frame_generation += 1;
        view.max_scroll_offset = (0.0, max_scroll_y); // Update max scroll
        // Re-clamp: a relayout can shrink the document (or a navigation can
        // replace it) while the user is scrolled past the new maximum, which
        // would render a translate into empty space.
        view.scroll_offset = (
            view.scroll_offset.0.min(view.max_scroll_offset.0),
            view.scroll_offset.1.min(max_scroll_y),
        );
        // window.scrollX/scrollY and the clamp on scrollTo read these.
        if let Some(bindings) = view.live_bindings() {
            bindings.set_scroll_state(view.scroll_offset, view.max_scroll_offset);
        }
        view.inspector.laid_out();
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
            bindings.set_forced_layout(self.forced_layout_for(id));
        }

        // Render
        self.render(id)?;

        Ok(repainted)
    }

    /// The display list of a laid-out tree, as the renderer takes it.
    pub(crate) fn display_list_for(&mut self, id: EngineViewId, root_box: &LayoutBox, source: ListBuild) -> DisplayList {
        wgate::note_list_build(source);
        let _display_list_span = tracing::info_span!("build_display_list").entered();
        let _display_list_time = time_stage(Stage::DisplayList);
        // The list shapes every line of text, and shaping resolves family
        // names: THIS view's declared faces must be the ones that resolve.
        // A relayout installed them when it started; the frames that build
        // a list over the boxes already laid out (a paint-only animation
        // frame, an element scroll) come here with whatever the last view
        // to paint left installed, and shaped the page's text in the
        // fallback font when that was another view (E52).
        self.install_web_fonts(id);
        let selected = self.selection_paint(id, root_box);
        let caret = self.caret_paint(id, root_box);
        let text_caret = match caret {
            Some(selection::CaretPaint::Text(node, offset)) => Some((node, offset)),
            _ => None,
        };
        // Any full paint ends the sequence of command patches.
        if let Some(view) = self.views.get(&id) {
            view.lay.spare_paint.borrow_mut().take();
        }
        // PASS-MEMO (TEXT-RELAYOUT): lines painted as in this view's last list are not shaped again.
        rustkit_layout::begin_paint_pass(id.0);
        let previous = self.views.get(&id).and_then(|v| v.display_list.clone());
        let mut dl = DisplayList::build_replacing(root_box, selected, text_caret, previous);
        // A host with no text where the caret is: the caret at the start of
        // its content box.
        if let Some(selection::CaretPaint::Box(host)) = caret {
            if let Some(b) = box_of_node(root_box, host) {
                let size = match b.style.font_size {
                    rustkit_css::Length::Px(px) => px,
                    _ => 16.0,
                };
                dl.commands.push(rustkit_layout::DisplayCommand::Caret {
                    x: b.dimensions.content.x,
                    y: b.dimensions.content.y,
                    height: size * 1.2,
                    color: b.style.color,
                });
            }
        }
        self.expand_resources(id, &mut dl);
        // An open `<select>` drop-down paints over the page.
        self.append_select_popup(id, &mut dl);
        work_counters::count(|c| {
            c.display_lists += 1;
            c.display_items += dl.commands.len() as u64;
        });
        dl
    }

    pub(crate) fn expand_resources(&mut self, id: EngineViewId, dl: &mut DisplayList) {
        use rustkit_layout::DisplayCommand;
        // Keep the original command buffer and text slots for HTML-only pages.
        if !dl.commands.iter().any(|c| matches!(c,
            DisplayCommand::Image { .. } | DisplayCommand::BackgroundImage { .. } | DisplayCommand::MaskedColor { .. }
        )) {
            if let Some(v) = self.views.get_mut(&id) {
                v.canvas_paints.clear();
            }
            return;
        }
        // Splice cached SVG documents in place of their Image commands.
        // Done once per layout (not per frame): the renderer only speaks
        // raster textures, so vector images become their own command
        // runs positioned in the image's dest_rect.
        // Normalize resource URLs to absolute, then splice SVGs.
        //
        // CSS `url(...)` is parsed without a base (the parser is a free
        // function with no document in scope), and `<img>` boxes carry
        // whatever the build produced. The loader caches under ABSOLUTE
        // urls, so any relative key here misses the cache and then fails
        // to parse in the paint path — `Invalid URL for image`, once per
        // image per frame. Rewriting here means the renderer only ever
        // sees keys that match what the loader stored.
        let mut expanded = Vec::with_capacity(dl.commands.len());
        // The canvases' paints from the last list; what this list does not
        // reuse or repaint is dropped with it.
        let (canvas_source, mut last_paints) = match self.views.get_mut(&id) {
            Some(v) => (v.canvases.clone(), std::mem::take(&mut v.canvas_paints)),
            None => (None, HashMap::new()),
        };
        let mut canvas_paints = HashMap::new();
        let commands = std::mem::take(&mut dl.commands);
        let mut relocate = dl.text_relocations();
        for (index, mut cmd) in commands.into_iter().enumerate() {
            relocate(index, expanded.len());
            // A canvas paints what script drew on it (canvas_paint), again
            // only when its recording or its box changed.
            if let rustkit_layout::DisplayCommand::Image { url, content_box: dest_rect, .. } = &cmd {
                if let Some(node) = frame_node(url) {
                    // A frame paints its own display list, clipped to the
                    // iframe's content box and moved to it.
                    let frame_list = self
                        .views
                        .get(&id)
                        .and_then(|v| v.frames.get(&node))
                        .and_then(|f| self.views.get(&f.view))
                        .and_then(|frame| frame.doc.display_list.clone().map(|list| (list, frame.doc.scroll_offset)));
                    let frame = self.views.get_mut(&id).and_then(|v| v.frames.get_mut(&node));
                    if let (Some((list, scroll)), Some(frame)) = (frame_list, frame) {
                        let parts = frame.scroll_index.visible(&list, scroll.1, dest_rect.height);
                        expanded.push(rustkit_layout::DisplayCommand::PushClip(*dest_rect));
                        expanded.push(rustkit_layout::DisplayCommand::PushTransform {
                            matrix: [1.0, 0.0, 0.0, 1.0, dest_rect.x, dest_rect.y],
                            origin: (0.0, 0.0),
                        });
                        append_scrolled(&mut expanded, parts.into_iter().flatten(), scroll);
                        expanded.push(rustkit_layout::DisplayCommand::PopTransform);
                        expanded.push(rustkit_layout::DisplayCommand::PopClip);
                    }
                    continue;
                }
            }
            // MEDIA-AVF M1.1: a media element's box with no metadata paints nothing. A
            // video's (`rustkit-video:`) paints its newest frame once the presenter has
            // one (step 3); until then the renderer finds no texture and skips it.
            if let rustkit_layout::DisplayCommand::Image { url, .. } = &cmd {
                if rustkit_layout::key_has_no_ratio(url) {
                    continue;
                }
            }
            if let rustkit_layout::DisplayCommand::Image { url, .. } = &cmd {
                if let Some(node) = canvas_paint::canvas_node(url) {
                    if let Some(source) = &canvas_source {
                        let paint = canvas_paint::CanvasPaint::reuse_or_paint(
                            last_paints.remove(&node),
                            source,
                            node,
                            &cmd,
                        );
                        if let Some(paint) = paint {
                            expanded.extend(paint.commands.iter().cloned());
                            canvas_paints.insert(node, paint);
                        }
                    }
                    continue;
                }
            }
            match &mut cmd {
                rustkit_layout::DisplayCommand::Image { url, .. }
                | rustkit_layout::DisplayCommand::BackgroundImage { url, .. }
                | rustkit_layout::DisplayCommand::MaskedColor { url, .. } => {
                    if let Some(abs) = self.resolve_resource_url_in(id, url) {
                        *url = abs.to_string();
                    }
                    self.cache_data_svg(url);
                }
                _ => {}
            }
            match &cmd {
                rustkit_layout::DisplayCommand::Image {
                    url,
                    dest_rect,
                    current_color,
                    ..
                } => {
                    if let Some(svg) = self.lctx.svg_cache.borrow().get(url) {
                        // The box's CSS color is what `currentColor`
                        // resolves to inside an inline <svg>; an <img>'s
                        // color is the initial black either way, so the
                        // raster lane is unaffected by passing it through.
                        append_svg_paint(&mut expanded, svg.render_with_color(
                            dest_rect.x,
                            dest_rect.y,
                            dest_rect.width,
                            dest_rect.height,
                            *current_color,
                        ));
                        continue;
                    }
                }
                rustkit_layout::DisplayCommand::BackgroundImage {
                    url,
                    rect,
                    size,
                    position,
                    offset,
                    repeat,
                } => {
                    if let Some(svg) = self.lctx.svg_cache.borrow().get(url) {
                        expanded.extend(svg_background_commands(svg, *rect, size, *position, *offset, *repeat));
                        continue;
                    }
                }
                // A vector mask is spliced like a vector background,
                // its paint recoloured to the masked colour with its
                // alpha kept (`mask-mode: alpha`). A raster mask stays
                // a `MaskedColor` for the renderer.
                rustkit_layout::DisplayCommand::MaskedColor {
                    color,
                    url,
                    rect,
                    size,
                    position,
                    offset,
                    repeat,
                } => {
                    if let Some(svg) = self.lctx.svg_cache.borrow().get(url) {
                        let mut cmds =
                            svg_background_commands(svg, *rect, size, *position, *offset, *repeat);
                        rustkit_layout::tint_mask_commands(&mut cmds, *color);
                        expanded.extend(cmds);
                        continue;
                    }
                }
                _ => {}
            }
            expanded.push(cmd);
        }
        drop(relocate);
        dl.commands = expanded.into();
        if let Some(v) = self.views.get_mut(&id) {
            v.canvas_paints = canvas_paints;
        }
    }

    /// LPF1: a relayout asked for by script writes that marked their elements for a new style
    /// and paint only (`written`, from the frame's `DirtySet`). As the pointer restyle does, it
    /// builds no more of the page than those elements, and, when their boxes come out as they were
    /// built last time but for what is painted, copies the paint onto the laid-out tree and paints
    /// it again: no full build and no layout. "As they were built last time" is the last full
    /// build kept before layout (`ViewLayout::script_unlaid`, patched here too): the document no
    /// longer has the old state to build. Anything else is a miss, named on the relayout line, and
    /// the full build that follows keeps its tree for the next frame.
    pub(crate) fn repaint_script_restyled(
        &mut self,
        id: EngineViewId,
        document: &Document,
        external_stylesheets: &[Stylesheet],
        size: (u32, u32),
        written: Vec<usize>,
    ) -> Result<bool, EngineError> {
        let miss = |why: &str| {
            debug!(?id, why, "Script restyle needs a full build");
            LAST_RESTYLE_MISS.with(|last| *last.borrow_mut() = format!("script: {why}"));
            Ok(false)
        };
        let Some(view) = self.views.get(&id) else {
            return Ok(false);
        };
        // The full build this relayout falls back to keeps its tree for the next one.
        view.lay.want_script_unlaid.set(true);
        let (Some(with), Some(_)) = (view.laid_with.as_ref(), view.layout.as_ref()) else {
            return miss("no layout");
        };
        if with.size != size {
            return miss("resized");
        }
        // C2X-ROOT-CLASS-PAINT: the sheets say these writes change only paint. With the root
        // element or body written (they have no box of their own to patch), the whole page is
        // built, compared with the kept tree, and its paint copied. #1825 R1: only against the
        // tree the published layout was built from; without one, the layout runs.
        if view.lay.script_roots_declared.replace(false) {
            let top = |raw: &usize| {
                document
                    .get_node(rustkit_dom::NodeId::new(*raw))
                    .is_some_and(|n| matches!(n.tag_name(), Some("html" | "body")))
            };
            if written.iter().any(top) {
                // The first such write in a document lays out; its build is kept
                // (`want_script_unlaid`, set above) for the next one. Keeping a tree from the
                // load on was a second box tree on every page with a `.dark .x { color }` rule
                // (#1825 R2 note).
                if view.lay.script_unlaid.borrow().is_none() || view.lay.script_unlaid_unpublished.get() {
                    return miss("no published kept tree for the whole-page paint");
                }
                return self.repaint_declared_paint(id, document, external_stylesheets);
            }
        }
        // A single background edit can be checked against the actual
        // published box, even before a second pre-layout tree exists.
        let mut unlaid = view.lay.script_unlaid.borrow_mut().take();
        if unlaid.is_none() && (written.len() != 1 || !background_patch::eligible(view)
            || document.has_shadow_roots() || view.lay.hidden_styles.wanted.get()
            || !view.lay.hidden_styles.svg_wanted.borrow().is_empty())
        {
            return miss("no kept tree");
        }
        // A forced read's tree is not the published one this path patches (TREE-REUSE step (1)).
        if view.lay.script_unlaid_unpublished.get() {
            *view.lay.script_unlaid.borrow_mut() = unlaid;
            return miss("the kept tree is a forced read's");
        }
        // The topmost written elements, and the elements above them: the build walks down those
        // and builds only what is under a root.
        // A miss before the patch below leaves the kept tree as it was: put it back, for a build
        // that splices into it (PR 3, `RUSTKIT_RETAINED_STYLES=boxes`). A full build replaces it.
        let RestylePlan { roots, path, pending } = match restyle_plan(document, &written) {
            Ok(plan) => plan,
            Err(why) => {
                *view.lay.script_unlaid.borrow_mut() = unlaid;
                return miss(why);
            }
        };
        let started = std::time::Instant::now();
        let (found, walked) = {
            let _build_time = time_stage(Stage::Build);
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
            self.build_layout_for_view(id, document, external_stylesheets);
            let build = RESTYLE_BUILD.with(|build| build.borrow_mut().take());
            match build {
                Some(build) => (build.found, build.walked),
                None => (HashMap::new(), 0),
            }
        };
        // A build numbers its elements in the order it reaches them (`element_id`): the build of
        // a few elements numbers them from the start. They take the numbers the full build gave
        // them, which the laid-out boxes keep.
        let mut found = found;
        let baseline = unlaid.as_ref().unwrap_or_else(|| view.layout.as_deref().unwrap());
        // MM-STYLE-WRITE-NO-MOVE: one walk of each tree finds every root's box, not one walk per
        // root and use (200 writes on 11k boxes was 5 x 200 walks of the tree).
        let wanted: HashSet<usize> = roots.iter().copied().collect();
        let baseline_paths = box_paths(baseline, &wanted);
        for root in &roots {
            if let (Some(fresh), Some(path)) = (found.get_mut(root), baseline_paths.get(root)) {
                adopt_build_ids(fresh, box_at(baseline, path));
            }
        }
        // Each root as built now against its box as built last time, and its laid-out box.
        let Some(view) = self.views.get_mut(&id) else {
            return Ok(false);
        };
        let Some(mut laid) = view.layout.take() else {
            *view.lay.script_unlaid.borrow_mut() = unlaid;
            return miss("no layout");
        };
        let mut colors = Vec::new();
        let mut boxed = Vec::with_capacity(roots.len());
        let mut why = None;
        let laid_paths = box_paths(&laid, &wanted);
        let unlaid_paths = unlaid.as_ref().map(|tree| box_paths(tree, &wanted));
        for root in &roots {
            let Some(fresh) = found.get(root) else {
                why = Some("a written element was not reached".to_string());
                break;
            };
            let kept_box = match (&unlaid, &unlaid_paths) {
                (Some(tree), Some(paths)) => paths.get(root).map(|path| box_at(tree, path)),
                _ => laid_paths.get(root).map(|path| box_at(&laid, path)),
            };
            match (kept_box, fresh.node_id.is_some()) {
                // No box before or now (`display: none`): nothing is painted.
                (None, false) => continue,
                (None, true) | (Some(_), false) => {
                    why = Some("a box came or went".to_string());
                    break;
                }
                (Some(kept), true) => {
                    if let Some(needs) = script_restyle_needs_layout(kept, fresh) {
                        why = Some(needs);
                        break;
                    }
                    let old = laid_paths.get(root).map(|path| box_at(&laid, path));
                    let Some(old) = old.filter(|old| same_shape(old, fresh)) else {
                        why = Some("layout moved boxes".to_string());
                        break;
                    };
                    if background_patch::color_only(old, fresh) {
                        colors.push((*root, old.style.background_color, fresh.style.background_color));
                    }
                    boxed.push(*root);
                }
            }
        }
        if unlaid.is_none() && (why.is_some() || colors.len() != 1 || !background_patch::eligible(view)) {
            view.layout = Some(laid);
            return miss("no kept tree");
        }
        if let Some(why) = why {
            view.layout = Some(laid);
            *view.lay.script_unlaid.borrow_mut() = unlaid;
            // More than paint changed. A one-off miss sits out nothing: the full build that follows
            // keeps its tree, and the next paint-only write takes the short path again (LPF3: a
            // tile coming or going on the Mac's MotionMark cost 60 full-build relayouts and a
            // `no kept tree` miss after them). Misses in a row sit out 1, 2, 4, ... relayouts, up to
            // the cap and then at it, keeping no tree until the last of them, so a page whose
            // writes keep changing layout pays neither an attempt nor a kept copy every frame. A
            // miss is in a row when no hit (and no idle stretch or navigation) came since the last
            // one; relayouts the path refused between them do not end the run (R1).
            let cooldown = view
                .lay
                .script_last_cooldown
                .get()
                .map_or(0, |last| (last * 2).clamp(1, SCRIPT_RESTYLE_COOLDOWN));
            view.lay.script_last_cooldown.set(Some(cooldown));
            view.lay.script_cooldown.set(cooldown);
            // With the box tree kept (`boxes`), the full build after this miss keeps its tree for
            // the next relayout's splice whatever the cooldown: letting it go left that splice
            // `no kept tree`, a full build of the page (BOXES-DIFF).
            view.lay
                .want_script_unlaid
                .set(cooldown == 0 || retained_styles_mode().keeps_boxes());
            return miss(&why);
        }
        {
            let laid = Rc::make_mut(&mut laid);
            for root in &boxed {
                // Moved, not copied: `found` is done with after this (RESTYLE-CHECK-CLONES).
                let Some(fresh) = found.remove(root) else {
                    continue;
                };
                if let Some(path) = laid_paths.get(root) {
                    let laid = box_at_mut(laid, path);
                    copy_all_paint(laid, &fresh);
                    copy_transform_and_opacity(laid, &fresh);
                }
                // The roots are the topmost written elements: replacing one box moves no other.
                if let (Some(tree), Some(path)) = (unlaid.as_mut(), unlaid_paths.as_ref().and_then(|p| p.get(root))) {
                    *box_at_mut(tree, path) = fresh;
                }
            }
        }
        *view.lay.script_unlaid.borrow_mut() = unlaid;
        view.lay.script_last_cooldown.set(None);
        let patched = if colors.len() == boxed.len() {
            background_patch::patch(view, &colors)
        } else {
            None
        };
        let display_list = patched.unwrap_or_else(|| {
            laid.forget_hit_overflow();
            Arc::new(self.display_list_for(id, &laid, ListBuild::Script))
        });
        let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
        view.layout = Some(laid);
        // Script reads of computed style answer from the restyled boxes.
        if let (Some(bindings), Some(layout)) = (view.live_bindings(), view.layout.as_ref()) {
            let _snapshot_time = time_stage(Stage::Snapshot);
            publish_geometry(bindings, layout, root_element_id(view), view.lay.clone());
        }
        view.display_list = Some(display_list);
        view.animation_list_behind = false;
        view.frame_generation += 1;
        view.lay.script_walked.set(Some(walked));
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
            bindings.set_forced_layout(self.forced_layout_for(id));
        }
        self.render(id)?;
        debug!(?id, roots = roots.len(), walked, ms = started.elapsed().as_secs_f64() * 1000.0, "Script restyle without layout");
        Ok(true)
    }

    /// C2X-ROOT-CLASS-PAINT: the script short path for writes the sheets say change only paint
    /// (`PAINT_DECLARED`: a class all of whose rules declare paint properties) on the root element
    /// or body. The whole page is built for its new styles; when every box of it differs from the
    /// kept tree (the published layout's build) in paint only, and the built tree has the laid-out
    /// tree's shape, every box's paint is copied onto the laid-out boxes and the view is painted
    /// without a layout. The tree
    /// as built is kept for the next script paint write, as a full build keeps it (its styles are
    /// the new ones). `false`: lay out in full.
    pub(crate) fn repaint_declared_paint(
        &mut self,
        id: EngineViewId,
        document: &Document,
        external_stylesheets: &[Stylesheet],
    ) -> Result<bool, EngineError> {
        let miss = |why: &str| {
            debug!(?id, why, "Declared paint restyle needs a full build");
            LAST_RESTYLE_MISS.with(|last| *last.borrow_mut() = format!("script: {why}"));
            Ok(false)
        };
        let Some(view) = self.views.get(&id) else {
            return Ok(false);
        };
        {
            let anims = view.lay.animations.borrow();
            if anims.running() || anims.svg_moving() {
                return miss("animations run");
            }
        }
        let started = std::time::Instant::now();
        let fresh = {
            let _build_time = time_stage(Stage::Build);
            self.build_layout_for_view(id, document, external_stylesheets)
        };
        let images = self.lctx.image_generation();
        let Some(view) = self.views.get_mut(&id) else {
            return Ok(false);
        };
        let kept = view.lay.script_unlaid.borrow_mut().take();
        view.lay.forced_splice_stamp.borrow_mut().take();
        let published = !view.lay.script_unlaid_unpublished.replace(false);
        // #1825 R1: the styles, not only the shape: every box of the new build may differ from the
        // tree the published layout was built from in paint only (what the LPF1 path compares).
        let Some(kept) = kept.filter(|_| published) else {
            return miss("no published kept tree");
        };
        let compare_started = std::time::Instant::now();
        let differs = declared_restyle_needs_layout(&kept, &fresh);
        let compare_ms = compare_started.elapsed().as_secs_f64() * 1000.0;
        crate::frame_stages::add_paint_compare(compare_ms);
        {
            fn boxes(b: &LayoutBox) -> usize {
                1 + b.children.iter().map(boxes).sum::<usize>()
            }
            let n = boxes(&kept);
            // Boxes and their styles only; text, images and the other heap parts are not counted.
            let bytes = n * (std::mem::size_of::<LayoutBox>() + std::mem::size_of::<ComputedStyle>());
            info!(?id, boxes = n, approx_mb = bytes as f64 / 1048576.0, compare_ms, "Declared paint compare");
        }
        // The kept tree is let go before anything else is built or kept (#1825 R1: two whole
        // trees alive at once on top of the laid-out one).
        drop(kept);
        if let Some(why) = differs {
            return miss(&format!("more than paint changed: {why}"));
        }
        let Some(mut laid) = view.layout.take() else {
            return miss("no layout");
        };
        if !same_shape(&laid, &fresh) {
            view.layout = Some(laid);
            return miss("layout moved boxes");
        }
        copy_all_paint(Rc::make_mut(&mut laid), &fresh);
        // Kept as `lay_out_document` keeps a build's tree: nothing animates (checked above).
        if view.lay.want_script_unlaid.get() {
            view.lay.script_unlaid_animated.set(false);
            view.lay.script_unlaid_generation.set(view.lay.animated.borrow().generation);
            view.lay.script_unlaid_images.set(images);
            *view.lay.script_unlaid.borrow_mut() = Some(fresh);
        }
        laid.forget_hit_overflow();
        let display_list = self.display_list_for(id, &laid, ListBuild::RootClass);
        let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
        view.layout = Some(laid);
        if let (Some(bindings), Some(layout)) = (view.live_bindings(), view.layout.as_ref()) {
            let _snapshot_time = time_stage(Stage::Snapshot);
            publish_geometry(bindings, layout, root_element_id(view), view.lay.clone());
        }
        view.display_list = Some(Arc::new(display_list));
        view.animation_list_behind = false;
        view.frame_generation += 1;
        view.lay.script_walked.set(Some(0));
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
            bindings.set_forced_layout(self.forced_layout_for(id));
        }
        self.render(id)?;
        debug!(?id, ms = started.elapsed().as_secs_f64() * 1000.0, "Declared paint restyle without layout");
        Ok(true)
    }

    /// The short path of a pointer restyle: `true` when the view was
    /// repainted without a layout, `false` when it has to be laid out.
    ///
    /// Only the elements that gained or lost `:hover` or `:active` since
    /// the last layout, what is under them, and the later siblings a rule
    /// with a sibling combinator right of the pseudo-class reaches
    /// (`PointerCompound::reach`) can be styled differently (a sheet that
    /// reads the pseudo-class where the index cannot place it takes the
    /// full path). Those subtrees are built twice, with the chains the
    /// layout was built with and with the chains as they are now; nothing
    /// else of the page is built. When the
    /// two differ only in paint properties (`ComputedStyle::copy_paint_only`)
    /// layout would give every box the size and place it already has: the
    /// properties are copied onto the laid-out boxes, the display list is
    /// built from them and the view is painted.
    pub(crate) fn repaint_restyled(
        &mut self,
        id: EngineViewId,
        document: &Document,
        external_stylesheets: &[Stylesheet],
        size: (u32, u32),
    ) -> Result<bool, EngineError> {
        let miss = |why: &str| {
            debug!(?id, why, "Pointer restyle needs a layout");
            LAST_RESTYLE_MISS.with(|last| *last.borrow_mut() = why.to_string());
            Ok(false)
        };
        let Some(view) = self.views.get(&id) else {
            return Ok(false);
        };
        let (Some(with), Some(_)) = (view.laid_with.as_ref(), view.layout.as_ref()) else {
            return miss("no layout");
        };
        if with.size != size {
            return miss("resized");
        }
        // CH2.E22: the focus moved since the page was painted. The builds
        // below read it as it was and as it is (the control that has the
        // keys, the chain the focus pseudo-classes match), and the old and
        // the new focused control are built again: their caret is drawn
        // from the patched boxes (`copy_changed_paint`).
        let focus_before = Focused {
            control: with.focused,
            chain: with.focus_chain.clone(),
            visible: with.focus_visible,
        };
        let focus_now = Focused {
            control: view.lay.focused_node.get().map(|node| node.raw()),
            chain: view.lay.focus_chain.borrow().clone(),
            visible: view.lay.focus_visible.get(),
        };
        let index = view.lay.rule_reads.borrow();
        let Some(reads) = index.as_ref().map(|index| &index.reads) else {
            return miss("no rule index");
        };
        if reads.hover.anywhere || reads.active.anywhere {
            // LAT20: with the shape of the selector, so a hand-test log says
            // which form to place next.
            let shape = reads.hover.anywhere_shape.or(reads.active.anywhere_shape).unwrap_or("unplaced");
            return miss(&format!("a rule reads the pseudo-class where no compound shows it ({shape})"));
        }
        let focus_moved = focus_before != focus_now;
        if focus_moved && (reads.focus.anywhere || reads.focus_within.anywhere || reads.focus_visible.anywhere) {
            return miss("a rule reads a focus pseudo-class where no compound shows it");
        }
        let before = (with.hover.clone(), with.active.clone());
        let now = (view.lay.hover_chain.borrow().clone(), view.lay.active_chain.borrow().clone());
        // Of the elements in one chain only, the ones a compound with the
        // pseudo-class can match, each with how many later siblings a rule
        // can style from it: no rule sees the others change.
        let mut changed: Vec<(usize, usize)> = Self::in_one_chain(&before.0, &now.0)
            .into_iter()
            .flat_map(|raw| Self::pointer_changes(view, &reads.hover, raw))
            .collect();
        changed.extend(
            Self::in_one_chain(&before.1, &now.1)
                .into_iter()
                .flat_map(|raw| Self::pointer_changes(view, &reads.active, raw)),
        );
        if focus_moved {
            changed.extend(Self::focus_changes(
                view,
                reads,
                (&focus_before.chain, focus_before.visible),
                (&focus_now.chain, focus_now.visible),
            ));
            if focus_before.control != focus_now.control {
                changed.extend([focus_before.control, focus_now.control].into_iter().flatten().map(|raw| (raw, 0)));
            }
        }
        drop(index);
        changed.sort_unstable();
        changed.dedup_by(|later, kept| {
            let same = later.0 == kept.0;
            if same {
                kept.1 = kept.1.max(later.1);
            }
            same
        });
        if changed.is_empty() {
            // The pointer went and came back between two layouts (or the
            // focus moved where no rule sees it, and no control's caret).
            if let Some(with) = self.views.get_mut(&id).and_then(|view| view.laid_with.as_mut()) {
                (with.hover, with.active) = now;
                focus_now.store(with);
            }
            return Ok(true);
        }

        // The elements to build again: each changed element, and the later
        // siblings a rule with a sibling combinator right of the
        // pseudo-class can style from it (`.a:hover + .b`, S22).
        let mut restyled: Vec<usize> = Vec::with_capacity(changed.len());
        for (raw, reach) in &changed {
            restyled.push(*raw);
            if *reach == 0 {
                continue;
            }
            let Some(node) = document.get_node(rustkit_dom::NodeId::new(*raw)) else {
                return miss("a changed element left the document");
            };
            let mut left = *reach;
            let mut next = node.next_sibling();
            while let Some(sibling) = next.filter(|_| left > 0) {
                if sibling.is_element() {
                    restyled.push(sibling.id.raw());
                    left -= 1;
                }
                next = sibling.next_sibling();
            }
        }
        restyled.sort_unstable();
        restyled.dedup();

        // The topmost restyled elements, and the elements above them: the
        // build walks down those and builds only what is under a root.
        let body = document.body().map(|body| body.id.raw());
        let mut above: HashMap<usize, Vec<usize>> = HashMap::new();
        for raw in &restyled {
            let Some(node) = document.get_node(rustkit_dom::NodeId::new(*raw)) else {
                return miss("a changed element left the document");
            };
            let mut chain = Vec::new();
            let mut parent = node.parent();
            while let Some(p) = parent {
                chain.push(p.id.raw());
                parent = p.parent();
            }
            above.insert(*raw, chain);
        }
        let roots: Vec<usize> = restyled
            .iter()
            .copied()
            .filter(|raw| !above[raw].iter().any(|up| restyled.contains(up)))
            .collect();
        let mut path = std::collections::HashSet::new();
        for root in &roots {
            // The root element and body have no box of their own to patch.
            if !body.is_some_and(|body| above[root].contains(&body)) {
                return miss("the root element or body changed");
            }
            path.extend(above[root].iter().copied());
        }
        // Each element on the path, with how many of its children lead to a
        // root (or are one); `above[root]` runs from the root's parent up.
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
        let started = std::time::Instant::now();
        let mut built = Vec::with_capacity(2);
        let mut walked = 0;
        for (chains, focus) in [(before, &focus_before), (now.clone(), &focus_now)] {
            let _build_time = time_stage(Stage::Build);
            if let Some(view) = self.views.get_mut(&id) {
                (*view.lay.hover_chain.borrow_mut(), *view.lay.active_chain.borrow_mut()) = chains;
                view.lay.focused_node.set(focus.control.map(rustkit_dom::NodeId::new));
                *view.lay.focus_chain.borrow_mut() = focus.chain.clone();
                view.lay.focus_visible.set(focus.visible);
            }
            // CH2.E19: the inline svgs' author paint follows the chains
            // (`button:hover svg path`): the map and the parsed icons of
            // this build's chains, kept by the pre-pass when unchanged.
            self.cache_svg_paint_styles(document, id, Some((size.0 as f32, size.1 as f32)));
            self.lctx.cache_inline_svgs(document, self.views.get(&id).map(|v| &*v.lay));
            RESTYLE_BUILD.with(|build| {
                *build.borrow_mut() = Some(RestyleBuild {
                    path: path.clone(),
                    roots: roots.iter().copied().collect(),
                    pending: pending.clone(),
                    found: HashMap::new(),
                    dropped: Default::default(),
                    refused: None,
                    walked: 0,
                    reached: Default::default(),
                })
            });
            self.build_layout_for_view(id, document, external_stylesheets);
            let build = RESTYLE_BUILD.with(|build| build.borrow_mut().take());
            walked += build.as_ref().map_or(0, |build| build.walked);
            built.push(build.map(|build| build.found).unwrap_or_default());
        }
        LAST_RESTYLE_WALKED.with(|last| last.set(walked));
        // The loop's last state is `now`: the chains are as they were.
        let (was, is) = (&built[0], &built[1]);
        for root in &roots {
            let (Some(was), Some(is)) = (was.get(root), is.get(root)) else {
                return miss("a changed element was not reached");
            };
            if pointer_restyle_needs_layout(was, is) {
                return miss(&restyle_needs_layout(was, is).unwrap_or_else(|| "style".to_string()));
            }
        }

        let Some(view) = self.views.get_mut(&id) else {
            return Ok(false);
        };
        let Some(mut laid) = view.layout.take() else {
            return Ok(false);
        };
        // A root with no box of its own in either build (`display: none`,
        // a sibling the reach took in) has nothing laid out to patch.
        let boxed: Vec<usize> = roots
            .iter()
            .copied()
            .filter(|root| is[root].node_id.is_some() || was[root].node_id.is_some())
            .collect();
        let placed = boxed
            .iter()
            .all(|root| box_of_node(&laid, *root).is_some_and(|laid| same_shape(laid, &is[root])));
        if !placed {
            view.layout = Some(laid);
            return miss("layout moved boxes");
        }
        for root in &boxed {
            if let Some(laid) = box_of_node_mut(Rc::make_mut(&mut laid), *root) {
                copy_changed_paint(laid, &was[root], &is[root]);
                copy_transform_and_opacity(laid, &is[root]);
            }
        }
        let patched = started.elapsed();
        laid.forget_hit_overflow();
        let display_list = self.display_list_for(id, &laid, ListBuild::Interaction);
        let listed = started.elapsed();
        let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
        view.layout = Some(laid);
        if let Some(with) = view.laid_with.as_mut() {
            (with.hover, with.active) = now;
            focus_now.store(with);
        }
        // Script reads of computed style answer from the restyled boxes.
        if let (Some(bindings), Some(layout)) = (view.live_bindings(), view.layout.as_ref()) {
            let _snapshot_time = time_stage(Stage::Snapshot);
            publish_geometry(bindings, layout, root_element_id(view), view.lay.clone());
        }
        view.display_list = Some(Arc::new(display_list));
        view.animation_list_behind = false;
        view.frame_generation += 1;
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
            bindings.set_forced_layout(self.forced_layout_for(id));
        }
        let snapshot = started.elapsed();
        self.render(id)?;
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
        let split = [
            ms(patched),
            ms(listed - patched),
            ms(snapshot - listed),
            ms(started.elapsed() - snapshot),
        ];
        debug!(
            ?id,
            builds_ms = split[0],
            display_list_ms = split[1],
            snapshot_ms = split[2],
            render_ms = split[3],
            "Pointer restyle without layout"
        );
        LAST_RESTYLE_SPLIT.with(|last| last.set(split));
        Ok(true)
    }


    /// Build a layout tree FOR A SPECIFIC VIEW.
    ///
    /// Owns the `building` scoping so no caller can
    /// forget it: without them the view-agnostic recursive builder cannot
    /// find live edit state and SILENTLY falls back to the frozen DOM
    /// attribute — typed text vanishes with no error. Every layout build
    /// goes through here.
    pub(crate) fn build_layout_for_view(
        &self,
        id: EngineViewId,
        document: &Document,
        external_stylesheets: &[Stylesheet],
    ) -> LayoutBox {
        self.lctx.with_building(self.build_view(id), || {
            self.lctx.build_layout_from_document(
                document,
                external_stylesheets,
                self.config.javascript_enabled,
            )
        })
    }

    /// What a build of view `id` reads of it, as it is now.
    /// A frame of the view's transitions (css-transitions-1 §3): lay the
    /// view out at the animation clock unless this turn already did, fire
    /// the transition events the builds queued (cancelling first those of
    /// elements no longer in the document), and lay out again for what
    /// their listeners wrote. Returns whether the view was laid out.
    pub(crate) fn settle_animations(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        let Some(view) = self.views.get(&id) else {
            return Ok(false);
        };
        let needs_frame = {
            let anims = view.lay.animations.borrow();
            anims.active() && anims.last_build_clock != Some(anims.clock_ms)
        };
        let mut laid = false;
        // LAT2: a frame that moves only paint keeps the laid-out boxes.
        if needs_frame && !self.paint_animation_frame(id)? {
            self.relayout_for(id, RelayoutCause::Animation)?;
            laid = true;
        }
        let Some(view) = self.views.get(&id) else {
            return Ok(laid);
        };
        let (events, unsupported) = {
            let document = view.document.clone();
            let mut anims = view.lay.animations.borrow_mut();
            anims.prune(|raw| {
                document
                    .as_ref()
                    .is_some_and(|document| Self::node_connected(document, raw))
            });
            (anims.take_events(), anims.take_unsupported())
        };
        // A `transition` naming a property the engine does not run is a
        // gap the Inspector lists (`CSSTransition.<property>`).
        for property in unsupported {
            view.inspector.unsupported_api("CSSTransition", &property, 1, None);
        }
        if events.is_empty() {
            return Ok(laid);
        }
        let Some(bindings) = view.live_bindings() else {
            return Ok(laid);
        };
        for event in &events {
            // A pseudo-element's events go to its element (CH2.E16).
            let (node, pseudo) = animations::split_key(event.node);
            let fired = if event.kind.starts_with("animation") {
                bindings.fire_animation_event(node, pseudo, event.kind, &event.name, event.elapsed_s)
            } else {
                bindings.fire_transition_event(node, pseudo, event.kind, &event.property, event.elapsed_s)
            };
            if let Err(e) = fired {
                debug!(?id, error = %e, kind = event.kind, "animation event failed");
            }
        }
        inspector_glue::drain_errors(bindings, &view.inspector, "timers");
        laid |= self.flush_script_dom_writes(id, Some(RelayoutCause::Animation))?;
        Ok(laid)
    }

    /// LAT2: one frame of the view's animations, transitions and Web
    /// Animations without a build or a layout. The animated elements are
    /// restyled from the style they cascaded to at the last build
    /// (`LayoutCtx::animation_frame`); when every value that moved is
    /// paint (`animations::is_paint_prop`), the new values are copied onto
    /// the laid-out boxes (and `color` onto the text runs that inherit
    /// it), the display list is built from them and the view is painted.
    /// `false` when the frame needs a relayout: a layout property moved,
    /// an element has no captured style, the boxes do not show the last
    /// frame, or anything else is pending for the view.
    pub(crate) fn paint_animation_frame(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        let miss = |why: &str| {
            debug!(?id, why, "Animation frame needs a layout");
            LAST_ANIMATION_MISS.with(|last| *last.borrow_mut() = why.to_string());
            Ok(false)
        };
        let Some(view) = self.views.get(&id) else {
            return Ok(false);
        };
        let (Some(with), Some(_), Some(_), Some(document)) =
            (view.laid_with.as_ref(), view.layout.as_ref(), view.display_list.as_ref(), view.document.clone())
        else {
            return miss("no layout");
        };
        if !view.relayout_pending.is_empty() || view.pending_dirty.is_some() || view.pointer_restyle {
            return miss("a relayout is pending");
        }
        // A2.2: an svg paint transition re-rasterises its svg, which only a
        // build does (no frame change carries an svg's raster yet).
        if view.lay.animations.borrow().svg_moving() {
            return miss("an svg paint transition runs");
        }
        let size = match view.headless_bounds {
            Some(b) => (b.width, b.height),
            None => match self.presenter.as_mut().map(|p| p.host_bounds(view.viewhost_id)) {
                Some(Ok(b)) => (b.width, b.height),
                _ => return miss("no bounds"),
            },
        };
        let view = &self.views[&id];
        if with.size != size {
            return miss("resized");
        }
        let started = std::time::Instant::now();
        let mut out_of_view = false;
        let changes = match self.lctx.animation_frame(self.build_view(id)) {
            Ok(changes) => changes,
            Err(why) => return miss(&why),
        };
        if !changes.is_empty() {
            let by_node: HashMap<usize, &layout_ctx::FrameChange> =
                changes.iter().map(|c| (c.node, c)).collect();
            let layout = view.layout.as_ref().expect("checked above");
            if let Err(why) = check_frame_over(layout, &document, &changes, &by_node) {
                return miss(&why);
            }
            // A parent paints its child frame's list directly into its own list.
            let top_level = !self.is_frame_view(id);
            let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
            let Some(mut laid) = view.layout.take() else {
                return Ok(false);
            };
            // IDLE-RELAYOUT F1: where the changed boxes painted last frame
            // and where they paint now; out of view both times, nothing
            // on screen changes.
            let viewport = (view.scroll_offset.0, view.scroll_offset.1, size.0 as f32, size.1 as f32);
            let was_out = top_level && frame_out_of_view(&laid, &by_node, viewport);
            apply_animation_frame(Rc::make_mut(&mut laid), &by_node);
            // A frame can move a box (a transform) with no layout.
            laid.forget_hit_overflow();
            apply_pseudo_frame(&view.lay, &changes);
            // Colour and opacity alone cannot move the bounds.
            let moves = changes.iter().any(|change| change.props.iter().any(|(index, _, _)| {
                matches!(animations::prop_name(*index), "transform" | "translate" | "rotate" | "scale")
            }));
            out_of_view = was_out && (!moves || frame_out_of_view(&laid, &by_node, viewport));
            if out_of_view {
                view.layout = Some(laid);
                view.animation_list_behind = true;
            } else {
                let display_list = self.display_list_for(id, &laid, ListBuild::Animation);
                let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
                view.layout = Some(laid);
                view.display_list = Some(Arc::new(display_list));
                view.animation_list_behind = false;
                // The images a frame paints are the ones laid out.
                let planned = view.images_planned_for == view.frame_generation;
                view.frame_generation += 1;
                if planned {
                    view.images_planned_for = view.frame_generation;
                }
            }
        }
        let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
        // Script reads of computed style and `getAnimations()` answer from
        // the frame.
        // LAT8: a frame that changed nothing keeps the geometry and styles
        // script already read (the animations' state is still renewed).
        if let (Some(bindings), Some(layout)) = (view.live_bindings(), view.layout.as_ref()) {
            if changes.is_empty() {
                publish_animations(bindings, &view.lay);
            } else {
                publish_geometry(bindings, layout, root_element_id(view), view.lay.clone());
            }
        }
        if !changes.is_empty() {
            if let Some(bindings) = self.views.get(&id).and_then(|v| v.live_bindings()) {
                bindings.set_forced_layout(self.forced_layout_for(id));
            }
        }
        // The frame's own cost: restyle, patch, display list. The commit
        // below is the presenter's (on the window thread in the app).
        let took_ms = started.elapsed().as_secs_f64() * 1000.0;
        if !changes.is_empty() && !out_of_view {
            self.render(id)?;
        }
        if let Some(view) = self.views.get_mut(&id) {
            let stats = &mut view.relayout_stats;
            // Consume the presample-painted mark on the first empty-change post-rAF
            // flush for this exact view so hidden/detached WAAPI writes do not
            // double-count the frame presampling already painted.
            let already_counted_presample =
                changes.is_empty() && PRESAMPLED_PAINTED.with(|s| s.borrow_mut().remove(&id));
            if !already_counted_presample {
                stats.layouts_skipped = stats.layouts_skipped.saturating_add(1);
                stats.animation_frames_painted = stats.animation_frames_painted.saturating_add(1);
            }
            stats.animation_paint_ms += took_ms;
        }
        debug!(?id, elements = changes.len(), took_ms, "Animation frame painted without layout");
        Ok(true)
    }

    /// Whether the node of raw id `raw` is in `document`'s tree.
    pub(crate) fn node_connected(document: &Document, raw: usize) -> bool {
        let Some(mut node) = document.get_node(rustkit_dom::NodeId::new(raw)) else {
            return false;
        };
        loop {
            match node.parent() {
                Some(parent) => node = parent,
                None => return matches!(node.node_type, NodeType::Document),
            }
        }
    }

    pub(crate) fn build_view(&self, id: EngineViewId) -> layout_ctx::BuildView {
        let view = self.views.get(&id);
        if let Some(view) = view {
            view.lay.animations.borrow_mut().disabled = self.config.disable_animations;
        }
        layout_ctx::BuildView {
            id,
            lay: view.map(|v| v.lay.clone()),
            url: view.and_then(|v| v.url.clone()),
            base_url: view.and_then(|v| v.base_url()),
            viewport: self.view_viewport(id),
            dpr: self.config.device_pixel_ratio,
            focus: view.and_then(|v| v.lay.focused_node.get()),
            external_sheets: view.map(|v| v.external_stylesheets.clone()).unwrap_or_default(),
            external_sheet_owners: view.map(|v| v.external_sheet_owners.clone()).unwrap_or_default(),
        }
    }

    /// Drop rules, layer statements and keyframes outside the viewport's
    /// media conditions. Without a viewport, keep only unconditional ones.
    pub(crate) fn keep_rules_for_viewport(stylesheets: &mut [Stylesheet], viewport: Option<(f32, f32)>) {
        for sheet in stylesheets.iter_mut() {
            // Both running animations and static captures use the last
            // applicable definition of a name. Preserve their source order.
            sheet.keyframes.retain(|frames| {
                frames.media.is_empty()
                    || viewport.is_some_and(|(w, h)| {
                        frames.media.iter().all(|m| rustkit_css::media_query_list_matches(m, w, h))
                    })
            });
            // A layer named inside an `@media` block that doesn't apply is
            // not declared, so its statement goes too. A statement's position
            // counts the rules before it, so re-count over the rules kept.
            if !sheet.layer_statements.is_empty() {
                let mut kept_before = Vec::with_capacity(sheet.rules.len() + 1);
                let mut kept = 0usize;
                for rule in &sheet.rules {
                    kept_before.push(kept);
                    if rule.media.is_empty()
                        || viewport.is_some_and(|(w, h)| rule.applies_at(w, h))
                    {
                        kept += 1;
                    }
                }
                kept_before.push(kept);
                sheet.layer_statements.retain_mut(|s| {
                    s.position = kept_before[s.position.min(kept_before.len() - 1)];
                    s.media.is_empty() || viewport.is_some_and(|(w, h)| s.applies_at(w, h))
                });
            }
            sheet.rules.retain(|rule| {
                rule.media.is_empty()
                    || viewport.is_some_and(|(w, h)| rule.applies_at(w, h))
            });
        }
    }

}
