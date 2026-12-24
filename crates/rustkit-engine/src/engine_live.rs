use super::*;

impl Engine {
    /// One turn of the live loop for a loaded page: run the timers that came
    /// due in the `elapsed_ms` since the last turn, answer what the page
    /// asked of the network, and lay out what the callbacks wrote.
    ///
    /// The load runs a page's timers once, on a virtual clock up to its
    /// horizon. This is what runs them afterwards: the caller's loop passes
    /// the real time since its last turn and comes back when
    /// [`LivePump::next_timer_ms`] says the next timer is due. Requests go
    /// through the document's own `FetchPolicy`, as they did during the
    /// load; a page with none (`load_html`) has no network.
    /// `true` when an inserted script is queued or its fetch is still out.
    /// Enqueues anything the page prepared since the last take. Does not
    /// run a script and does not wait.
    pub(crate) fn inserted_chain_pending(
        &self,
        id: EngineViewId,
        bindings: &DomBindings,
        loader: &Arc<ResourceLoader>,
        referrer: &SubresourceReferrer,
        inspector: &Arc<Inspector>,
    ) -> bool {
        let Some(inserted) = self.views.get(&id).map(|view| view.live_inserted.clone()) else {
            return false;
        };
        if !script_net::enqueue_inserted_scripts(bindings, loader, referrer, inspector, &inserted) {
            return false;
        }
        inserted.pending()
    }

    /// The views that share `id`'s runtime: a frame's runtime is its parent's (a child realm), so the
    /// frame tree is one unit. Walks up to the top of the tree, then down.
    ///
    /// Only a view's current frames count: after a navigation the old page's frame views stay in
    /// `frames` until `drive_frames` clears them (`frames_nav` still names the old document), and they
    /// belong to a runtime that is gone. Following them would retire the new page with the old one's.
    pub(crate) fn script_tree(&self, id: EngineViewId) -> Vec<EngineViewId> {
        let current = |v: &ViewState| v.frames_nav == v.nav_id;
        let mut top = id;
        while let Some(parent) = self
            .views
            .iter()
            .find(|(_, v)| current(v) && v.frames.values().any(|f| f.view == top))
            .map(|(parent, _)| *parent)
        {
            top = parent;
        }
        let mut all = Vec::new();
        let mut stack = vec![top];
        while let Some(at) = stack.pop() {
            if let Some(view) = self.views.get(&at) {
                all.push(at);
                if current(view) {
                    stack.extend(view.frames.values().map(|f| f.view));
                }
            }
        }
        all
    }

    /// Retire the script of `id` and of every view that shares its runtime.
    pub(crate) fn retire_script(&mut self, id: EngineViewId) {
        for at in self.script_tree(id) {
            if let Some(view) = self.views.get_mut(&at) {
                view.doc.script_retired = true;
            }
        }
    }

    /// A view that set its own flag (the sites that hold the view borrowed) retires the views that share
    /// its runtime, before the next turn runs anything in them.
    pub(crate) fn spread_retirement(&mut self, id: EngineViewId) {
        let tree = self.script_tree(id);
        if tree.iter().any(|at| self.views.get(at).is_some_and(|v| v.doc.script_retired)) {
            for at in tree {
                if let Some(view) = self.views.get_mut(&at) {
                    view.doc.script_retired = true;
                }
            }
        }
    }

    /// A yielded load whose view was retired (a panic in its script): the tail runs no more script, but the
    /// load still ends, `PageLoaded` and all (the page is as loaded as it will get).
    pub(crate) async fn finish_retired_tail(&mut self, id: EngineViewId, nav_id: u64) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.load_tail != Some(nav_id) {
            return;
        }
        view.load_tail = None;
        if view.nav_id == nav_id {
            view.live_inserted.abandon();
        }
        if let Err(e) = self.publish_yielded_load(id, nav_id).await {
            warn!(?id, error = %e, "A retired view's yielded load failed while it was finishing");
        }
        if let Some(view) = self.views.get(&id) {
            if view.control.loading_nav() == nav_id {
                view.control.end_load(nav_id);
            }
        }
    }

    pub(crate) fn abandon_load_tail(&mut self, id: EngineViewId, nav_id: u64) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.load_tail != Some(nav_id) {
            return;
        }
        view.load_tail = None;
        // A newer document owns the queue. Retire already dropped the old
        // jobs; abandoning here would cancel the new document's.
        if view.nav_id == nav_id {
            view.live_inserted.abandon();
        }
        view.control.end_load(nav_id);
    }

    pub(crate) fn tail_watch(&self, id: EngineViewId, nav_id: u64) -> Option<NavWatch> {
        let view = self.views.get(&id)?;
        Some(NavWatch {
            canceller: NavCanceller::new(view.control.clone(), view.nav_signal.clone()),
            nav_id,
        })
    }

    pub(crate) fn note_tail_pump(&mut self, id: EngineViewId, found: script_net::Pump) -> bool {
        let Some(view) = self.views.get_mut(&id) else {
            return found.poisoned;
        };
        let inspector = view.inspector.clone();
        let inserted = view.live_inserted.clone();
        Self::absorb_inserted_pump(&mut view.script_log, &inspector, found, &inserted)
    }

    /// One live turn of a parked load: at most one arrived inserted script.
    /// When nothing is left queued, fire `load` and finish the document.
    pub(crate) async fn advance_load_tail(&mut self, id: EngineViewId) {
        let Some(nav_id) = self.views.get(&id).and_then(|view| view.load_tail) else {
            return;
        };
        if self.nav_superseded(id, nav_id) {
            self.abandon_load_tail(id, nav_id);
            return;
        }
        let loader = self.loader.clone();
        let referrer = self.subresource_referrer(id);
        let ready = self
            .views
            .get(&id)
            .is_some_and(|view| view.bindings.is_some());
        if !ready {
            self.abandon_load_tail(id, nav_id);
            return;
        }
        if self.views.get(&id).is_some_and(|view| view.doc.script_retired) {
            self.finish_retired_tail(id, nav_id).await;
            return;
        }
        let Some(view) = self.views.get(&id) else {
            return;
        };
        let Some(bindings) = view.live_bindings() else {
            return;
        };
        let inserted = view.live_inserted.clone();
        let inspector = view.inspector.clone();
        let found = script_net::drive_at_most_one(
            bindings,
            &loader,
            &referrer,
            &inspector,
            &inserted,
            !script_js_exhausted(),
        );
        let poisoned = self.note_tail_pump(id, found);
        if poisoned {
            if let Some(view) = self.views.get_mut(&id) {
                view.doc.script_retired = true;
            }
        }
        if poisoned && !self.nav_superseded(id, nav_id) {
            self.finish_retired_tail(id, nav_id).await;
            return;
        }
        if poisoned || self.nav_superseded(id, nav_id) {
            self.abandon_load_tail(id, nav_id);
            return;
        }
        let idle = self
            .views
            .get(&id)
            .is_some_and(|view| view.load_tail == Some(nav_id) && !view.live_inserted.pending());
        if idle {
            self.complete_load_tail(id, nav_id).await;
        }
    }

    /// The chain is idle. `readyState` becomes `complete`, `window` `load`
    /// fires, then the timer horizon and scripts the load handler inserted.
    /// `PageLoaded` is sent after that, not before.
    ///
    /// This runs inside a live turn, on the window's thread, so it waits
    /// for no answer. What the load handler and the horizon's timers ask
    /// of the network is started by the rest of this turn, as any live
    /// request is, and answered on a later one. Until #727's R1 (H1) the
    /// tail pumped those requests here with the load's 30 s network cap:
    /// a slow beacon from a `load` handler held the window for as long.
    pub(crate) async fn complete_load_tail(&mut self, id: EngineViewId, nav_id: u64) {
        if self.nav_superseded(id, nav_id) {
            self.abandon_load_tail(id, nav_id);
            return;
        }
        let horizon = self.config.timer_horizon_ms;
        let loader = self.loader.clone();
        let referrer = self.subresource_referrer(id);
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.load_tail != Some(nav_id) {
            return;
        }
        // A view whose script was retired (a panic in an earlier turn) finishes no more of a load that
        // would run script: the tail is dropped and the load ends.
        if view.doc.script_retired {
            self.abandon_load_tail(id, nav_id);
            return;
        }
        view.load_tail = None;
        let Some(bindings) = view.bindings.take() else {
            view.control.end_load(nav_id);
            return;
        };
        let mut log = std::mem::take(&mut view.script_log);
        let inspector = view.inspector.clone();
        let watch = NavWatch {
            canceller: NavCanceller::new(view.control.clone(), view.nav_signal.clone()),
            nav_id,
        };
        let watch = Some(watch);

        let mut stopped = nav_cancel::cancelled(watch.as_ref());
        let mut tail_panicked = false;
        if !stopped {
            self.refresh_layout_for_script(id, &bindings);
            // E54: the images that have settled hear `load` or `error`
            // before the window's `load` (the live turns since the yield
            // told most of them already). Nothing is waited for here.
            self.note_image_writes_of(id, &bindings);
            let (_, events) = self.image_events_due(id, false);
            if !events.is_empty() {
                let (caught, _) = with_script_js(&bindings, || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Self::fire_image_events(&bindings, &events)))
                });
                stopped = caught.is_err();
                tail_panicked |= stopped;
                self.refresh_layout_for_script(id, &bindings);
            }
        }
        if !stopped {
            // The same lines the blocking load logs. A yielded tail used to
            // fire `load` without them, so a live run never showed
            // `source=event:load`.
            info!(source = "event:load", "Running page lifecycle step");
            inspector.lifecycle("load");
            let step_started = std::time::Instant::now();
            let (caught, load_stopped) = with_script_js(&bindings, || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    #[cfg(test)]
                    timer_turn_tests_hook::at("tail_load");
                    bindings
                        .set_ready_state("complete")
                        .map_err(Self::strip_binding)?;
                    bindings
                        .fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, "load")
                        .map_err(Self::strip_binding)
                }))
            });
            if load_stopped {
                log_script_stopped("event:load", step_started.elapsed().as_millis() as u64, take_script_js_overrun());
            }
            // A step that ends in a record of its own has its time there,
            // not in its errors' records too (SCRIPT-TIME-DUP).
            let own_record = !matches!(caught, Ok(Ok(())));
            match caught {
                Ok(Ok(())) => {}
                Ok(Err(message)) => {
                    log_step_threw(&mut log, &inspector, "event:load", step_started.elapsed().as_millis() as u64, message)
                }
                Err(_) => {
                    log.push(ScriptRecord {
                        source: "event:load".into(),
                        bytes: 0,
                        elapsed_ms: step_started.elapsed().as_millis() as u64,
                        outcome: ScriptOutcome::EngineFailed(EngineFailure::Panic),
                    });
                    stopped = true;
                    tail_panicked = true;
                }
            }
            info!(
                source = "event:load",
                elapsed_ms = step_started.elapsed().as_millis() as u64,
                callbacks = 0u32,
                "Page lifecycle step done"
            );
            let step_ms = if own_record { 0 } else { step_started.elapsed().as_millis() as u64 };
            inspector_glue::drain_reports(&bindings, &inspector, &mut log, "event:load", step_ms);
        }
        if !stopped && !self.nav_superseded(id, nav_id) {
            self.refresh_layout_for_script(id, &bindings);
            info!(source = "timers", "Running page lifecycle step");
            let step_started = std::time::Instant::now();
            let mut timer_callbacks = 0u32;
            let (caught, timer_stopped) = with_script_js(&bindings, || {
                let _job = rustkit_js::DiagJob::enter("timer");
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    bindings
                        .run_timers(horizon, MAX_TIMER_CALLBACKS)
                        .map_err(Self::strip_binding)
                }))
            });
            if timer_stopped {
                log_script_stopped("timers", step_started.elapsed().as_millis() as u64, take_script_js_overrun());
            }
            // A step that ends in a record of its own has its time there,
            // not in its errors' records too (SCRIPT-TIME-DUP).
            let own_record = !matches!(caught, Ok(Ok(_)));
            match caught {
                Ok(Ok(ran)) => timer_callbacks = ran,
                Ok(Err(message)) => {
                    log_step_threw(&mut log, &inspector, "timers", step_started.elapsed().as_millis() as u64, message)
                }
                Err(_) => {
                    log.push(ScriptRecord {
                        source: "timers".into(),
                        bytes: 0,
                        elapsed_ms: step_started.elapsed().as_millis() as u64,
                        outcome: ScriptOutcome::EngineFailed(EngineFailure::Panic),
                    });
                    stopped = true;
                    tail_panicked = true;
                }
            }
            info!(
                source = "timers",
                elapsed_ms = step_started.elapsed().as_millis() as u64,
                callbacks = timer_callbacks,
                "Page lifecycle step done"
            );
            let step_ms = if own_record { 0 } else { step_started.elapsed().as_millis() as u64 };
            inspector_glue::drain_reports(&bindings, &inspector, &mut log, "timers", step_ms);
        }
        if !stopped {
            // A script the load handler inserted does not delay `load`,
            // which has already fired. Run one whose body is already here.
            // Not waiting, it never pumps the network.
            let mut no_pump = |_: Option<(u64, u32)>| async { None };
            stopped = self
                .settle_inserted_scripts(
                    id,
                    &bindings,
                    &mut log,
                    &loader,
                    &referrer,
                    &inspector,
                    watch.as_ref(),
                    tokio::time::Instant::now(),
                    !script_js_exhausted(),
                    false,
                    &mut no_pump,
                )
                .await;
        }
        if let Some(view) = self.views.get_mut(&id) {
            log.append(&mut view.script_log);
            view.script_log = log;
            view.bindings = Some(bindings);
        }
        // A panic in a yielded load's image event, `load` listener or timer horizon retires the script;
        // the load itself still finishes (the page is as loaded as it will get), unless a cancel or a
        // newer navigation took it.
        let finish_anyway = tail_panicked && !nav_cancel::cancelled(watch.as_ref());
        if tail_panicked {
            self.retire_script(id);
        }
        if (stopped && !finish_anyway) || self.nav_superseded(id, nav_id) {
            if let Some(view) = self.views.get(&id) {
                if view.nav_id == nav_id {
                    view.live_inserted.abandon();
                }
                if view.control.loading_nav() == nav_id {
                    view.control.end_load(nav_id);
                }
            }
            return;
        }
        if let Err(e) = self.publish_yielded_load(id, nav_id).await {
            warn!(?id, error = %e, "Yielded load failed while it was finishing");
        }
        if let Some(view) = self.views.get(&id) {
            if view.control.loading_nav() == nav_id {
                view.control.end_load(nav_id);
            }
        }
    }

    pub(crate) fn strip_binding(error: rustkit_bindings::BindingError) -> String {
        let message = error.to_string();
        message
            .strip_prefix("JS error: Execution error: ")
            .map(str::to_string)
            .unwrap_or(message)
    }

    /// Images the yielded load's scripts added, then `PageLoaded`.
    ///
    /// Same ending as [`Engine::load_url`]: a cancel or a newer navigation
    /// sends nothing.
    pub(crate) async fn publish_yielded_load(
        &mut self,
        id: EngineViewId,
        nav_id: u64,
    ) -> Result<(), EngineError> {
        if self.nav_superseded(id, nav_id) {
            return Ok(());
        }
        if let Some(view) = self.views.get(&id) {
            let settled = load_lost_a_script(&view.script_log)
                && view
                    .document
                    .as_ref()
                    .is_some_and(|document| document.settle_custom_element_definitions());
            if let (true, Some(bindings)) = (settled, view.live_bindings()) {
                bindings.mark_dirty(DomDirty::Style);
            }
        }
        self.flush_script_dom_writes(id, None)?;
        let Some(watch) = self.tail_watch(id, nav_id) else {
            return Ok(());
        };
        let leaving = self.config.follows_script_navigation
            && self
                .views
                .get(&id)
                .and_then(|view| view.live_bindings())
                .is_some_and(|bindings| bindings.navigation_requested());
        if leaving {
            info!(
                ?id,
                "Page asked to navigate: not waiting for images its scripts added"
            );
        }
        // The images the scripts added are fetched as a live turn's are: no
        // turn waits for them, and the turn they arrive on lays them out.
        // This is the window's thread (#727 R1 H1).
        if !leaving && !watch.is_cancelled() {
            match self.plan_image_loads(id, true) {
                Ok(Some(plan)) if !plan.is_empty() => {
                    if let Some(view) = self.views.get_mut(&id) {
                        view.live_images.extend(Self::start_planned_images(plan));
                    }
                }
                Ok(_) => {}
                Err(e) => warn!(?e, "Failed to load images added by page scripts"),
            }
        }
        if self.nav_superseded(id, nav_id) {
            return Ok(());
        }
        let still_loading = self
            .views
            .get(&id)
            .is_some_and(|view| view.control.end_load(nav_id));
        if !still_loading {
            debug!(?id, nav_id, "Yielded load was cancelled as it finished");
            return Ok(());
        }
        self.scroll_to_loaded_fragment(id);
        // A resize observation held for a frame gets that frame now: no turn may follow.
        if let Err(e) = self.run_held_observation_frame(id) {
            debug!(?id, ?e, "Held resize observation frame failed");
        }
        let view = self
            .views
            .get_mut(&id)
            .ok_or(EngineError::ViewNotFound(id))?;
        view.navigation
            .finish_navigation()
            .map_err(|e| EngineError::NavigationError(e.to_string()))?;
        let url = view
            .url
            .clone()
            .unwrap_or_else(|| Url::parse("about:blank").expect("about:blank parses"));
        let title = view.title.clone();
        if let Some(ref title) = title {
            let _ = self.event_tx.send(EngineEvent::TitleChanged {
                view_id: id,
                title: title.clone(),
            });
        }
        view.inspector
            .emit_with(|inspector| InspectorEvent::LoadFinished {
                url: Some(inspector.url(&url)),
                scripts_over_budget: view
                    .script_log
                    .iter()
                    .filter(|record| record.outcome == ScriptOutcome::OverBudget)
                    .count() as u32,
            });
        let _ = self.event_tx.send(EngineEvent::PageLoaded {
            view_id: id,
            url,
            title: view.title.clone(),
        });
        Ok(())
    }

    /// One live turn that steps the page's clock by `elapsed_ms` of virtual time the page has not
    /// lived through yet (a capture's settle, a test): every timer due inside it runs on that clock,
    /// and what it sets counts from its own due time. The app's loops, whose `elapsed_ms` is real time
    /// that has passed, use [`Self::pump_live_real`].
    pub async fn pump_live(&mut self, id: EngineViewId, elapsed_ms: u64) -> LivePump {
        self.pump_live_on(id, elapsed_ms, false).await
    }

    /// One live turn after `elapsed_ms` of real time: a timer due inside it was held back (a long
    /// task, a late turn), so it runs once, and what it sets (a chain's next link, an interval's next
    /// run) counts from the turn's time, as in Chrome, not from the due time it was held back from
    /// (CLOCK3: a 10 ms chain replayed every link it had missed in one turn).
    pub async fn pump_live_real(&mut self, id: EngineViewId, elapsed_ms: u64) -> LivePump {
        self.pump_live_on(id, elapsed_ms, true).await
    }

    /// [`Self::pump_live_real`] for a turn whose clock kept `fraction_ms` of real time it did not
    /// give the page (the content loop's `LiveClock`): the turn's real instant is that much
    /// earlier than its start, so the timers' clock reads real time (LINKS-SLOW).
    pub async fn pump_live_real_at(&mut self, id: EngineViewId, elapsed_ms: u64, fraction_ms: f64) -> LivePump {
        LIVE_FRACTION_MS.with(|f| f.set(if fraction_ms.is_finite() && fraction_ms > 0.0 { fraction_ms } else { 0.0 }));
        let out = self.pump_live_on(id, elapsed_ms, true).await;
        LIVE_FRACTION_MS.with(|f| f.set(0.0));
        out
    }

    /// Nested browsing contexts, Stage 2: take what this view's document
    /// asked of its iframes and do it. A same-origin `src` (or none:
    /// about:blank) is fetched, parsed and bound in a new realm of the
    /// view's runtime; its classic scripts run in document order, then its
    /// `DOMContentLoaded` and `load`, then `load` at the iframe element.
    /// A cross-origin `src` is not fetched: the frame stays blank and the
    /// element hears `load`; so does a frame with a `sandbox` attribute
    /// (`frame_sandbox_tests`). A frame whose element left, or that is
    /// navigated again, is dropped first. Not here yet (later stages):
    /// layout and paint of the frame, the child's timers and network
    /// (`fetch`/XHR), module scripts, nested frames, the parent's `load`
    /// waiting for its frames.
    /// The URLs of view `id`'s document and of each document above it, from
    /// `id` up to the top page (frames are found through their parents'
    /// `frames`). Its length less one is `id`'s nesting depth.
    pub(crate) fn frame_ancestry_urls(&self, id: EngineViewId) -> Vec<Option<Url>> {
        let mut out = Vec::new();
        let mut cur = Some(id);
        while let Some(at) = cur {
            out.push(self.views.get(&at).and_then(|v| v.doc.url.clone()));
            cur = self
                .views
                .iter()
                .find(|(_, v)| v.frames.values().any(|f| f.view == at))
                .map(|(pid, _)| *pid);
            if out.len() > MAX_FRAME_DEPTH + 1 {
                break;
            }
        }
        out
    }

    pub(crate) async fn drive_frames(&mut self, id: EngineViewId) {
        let loader = self.loader.clone();
        let referrer = self.subresource_referrer(id);
        let (requests, page_url, policy) = {
            let Some(view) = self.views.get_mut(&id) else { return };
            let Some(parent) = view.doc.live_bindings() else { return };
            let mut stale = Vec::new();
            if view.frames_nav != view.nav_id {
                // A new document: the old one's frames went with its runtime.
                stale.extend(view.frames.drain().map(|(_, f)| f.view));
                view.frames_nav = view.nav_id;
                if let Err(e) = parent.scan_frames() {
                    debug!(error = %e, "frames: the scan for the parser's iframes failed");
                }
            }
            let requests = parent.take_frame_requests();
            let out = (requests, view.doc.url.clone(), view.doc.script_policy.clone());
            for fid in stale {
                self.views.remove(&fid);
            }
            out
        };
        let mut changed = false;
        // What decides whether a frame of this document may load at all: its
        // nesting depth and the URLs above it (the requesting document first).
        let ancestry = self.frame_ancestry_urls(id);
        // An idle frames turn: nothing to drain. Spares are built only on one
        // (Atlas ruling C): never inside a drain on the load path.
        let idle = requests.is_empty();
        for request in requests {
            changed |= self.drop_frame(id, request.node);
            let Some(mut target) = request.url.as_deref().and_then(|u| Url::parse(u).ok()) else { continue };
            // A nesting cap, so a chain of frames cannot recurse without end
            // (a stated deviation: Chrome caps the frame count, not the
            // depth). Past it, the floor: no document, no window, one `load`.
            if ancestry.len() > MAX_FRAME_DEPTH {
                if let Some(parent) = parent_of_view(self, id) {
                    let _ = parent.frame_loaded(request.node, false);
                }
                continue;
            }
            // Chrome's recursion check (Blink allows one level of
            // self-reference): a frame whose URL is already the URL of two of
            // the documents above it, fragment aside, is left blank.
            if target.scheme() != "about" {
                let unfragmented = |u: &Url| {
                    let mut u = u.clone();
                    u.set_fragment(None);
                    u
                };
                let wanted = unfragmented(&target);
                let seen = ancestry.iter().flatten().filter(|u| unfragmented(u) == wanted).count();
                if seen >= 2 {
                    target = Url::parse("about:blank").expect("about:blank");
                }
            }
            let blank = target.scheme() == "about";
            let same_origin = page_url.as_ref().is_some_and(|page| page.origin() == target.origin());
            fn parent_of(engine: &Engine, id: EngineViewId) -> Option<&DomBindings> {
                engine.views.get(&id).and_then(|v| v.doc.live_bindings())
            }
            // A frame with a `sandbox` attribute (as it was when the page
            // asked for this navigation) takes the same path, whatever the
            // attribute's tokens: `allow-scripts` and `allow-same-origin`
            // are not acted on in this stage.
            if request.sandbox.is_some() || (!blank && !same_origin) {
                // The cross-origin floor: no request, no document, one `load`.
                if let Some(parent) = parent_of(self, id) {
                    let _ = parent.frame_loaded(request.node, false);
                }
                continue;
            }
            // A spare the page half attached inside the insertion
            // (JETSTREAM-IFRAME-SYNC): adopt it instead of making a child. It
            // is already bound to its about:blank document and is the frame's
            // window; what is left is its size, and the view below.
            let adopted = if request.prebuilt && blank {
                parent_of(self, id).and_then(|parent| parent.take_spare().map(|child| (child, parent.frame_size(request.node))))
            } else {
                None
            };
            // An adopted spare's document was never parsed from a response:
            // it is the blank document plus what script wrote into it since
            // the insertion, and `document.write` already ran those scripts.
            let was_adopted = adopted.is_some();
            let (child, document, target, width, height) = if let Some((child, (width, height))) = adopted {
                let document = child.document();
                let held = parent_of(self, id).is_some_and(|parent| parent.frame_holds_window(request.node));
                let Some(document) = document.filter(|_| held && child.set_dimensions(width, height).is_ok()) else {
                    if let Some(parent) = parent_of(self, id) {
                        parent.drop_child(child);
                    }
                    continue;
                };
                (child, document, target, width, height)
            } else {
            // The document's URL is the response's, after redirects; it is
            // same-origin only when every URL of the chain is the page's
            // origin (one that left and came back is not).
            let (html, target) = if blank {
                ("<html><head></head><body></body></html>".to_string(), target)
            } else {
                let fetched = loader.fetch(referrer.get_for(target.clone(), RequestDestination::Iframe)).await;
                let page_origin = page_url.as_ref().map(|page| page.origin());
                let ours = |url: &Url| page_origin.as_ref().is_some_and(|origin| *origin == url.origin());
                match fetched {
                    Ok(response) if response.redirect_chain.iter().any(|(url, _)| !ours(url)) || !ours(&response.url) => {
                        // The cross-origin floor, as for a cross-origin `src`.
                        if let Some(parent) = parent_of(self, id) {
                            let _ = parent.frame_loaded(request.node, false);
                        }
                        continue;
                    }
                    Ok(response) if response.ok() => {
                        let url = response.url.clone();
                        let essence = response.content_type.as_ref().map(|m| m.essence_str().to_ascii_lowercase());
                        let kind = FrameDocumentKind::of(essence.as_deref());
                        if kind == FrameDocumentKind::Download {
                            // Chrome downloads it: the frame keeps its
                            // initial document and hears no `load`.
                            continue;
                        }
                        let body = response.text().await.unwrap_or_default();
                        (kind.markup(body, &url), url)
                    }
                    Ok(response) => (String::new(), response.url.clone()),
                    // No response to decide on (the loader refused a
                    // redirect, or the request failed): the floor too.
                    Err(_) => {
                        if let Some(parent) = parent_of(self, id) {
                            let _ = parent.frame_loaded(request.node, false);
                        }
                        continue;
                    }
                }
            };
            // With the engine's scripting setting, as the top-level load
            // parses (HTML §13.2.3.5: `<noscript>` content is text).
            let Ok(document) = Document::parse_html_scripted(&html, self.config.javascript_enabled) else {
                if let Some(parent) = parent_of(self, id) {
                    let _ = parent.frame_loaded(request.node, false);
                }
                continue;
            };
            let document = Rc::new(document);
            let Some((child, (width, height))) = parent_of(self, id).and_then(|parent| {
                let child = parent.new_child().ok()?;
                Some((child, parent.frame_size(request.node)))
            }) else {
                continue;
            };
            // A frame's own frames are browsing contexts too (with nested
            // contexts on, as the top page's are): a frame made inside a
            // frame gets a window, as in Chrome (JetStream's `magicframe`).
            let bound = child
                .set_document(document.clone())
                .and_then(|_| child.set_location(&target))
                .and_then(|_| child.set_dimensions(width, height))
                .and_then(|_| child.enable_net_bridge())
                .and_then(|_| if self.config.nested_contexts { child.enable_frames() } else { Ok(()) })
                // A frame's realm has WebAssembly too, with the flag on.
                .and_then(|_| if self.config.webassembly { child.enable_webassembly() } else { Ok(()) });
            if bound.is_ok() && blank {
                if let Some(parent) = parent_of(self, id) {
                    child.inherit_origin_from(parent);
                }
            }
            let attached = bound.is_ok()
                && parent_of(self, id).is_some_and(|parent| matches!(parent.attach_frame(request.node, &child), Ok(true)));
            if !attached {
                if let Some(parent) = parent_of(self, id) {
                    parent.drop_child(child);
                }
                continue;
            }
            (child, document, target, width, height)
            };
            // The frame's own page state, offscreen, at its viewport.
            let bounds = Bounds { x: 0, y: 0, width: width.round().max(1.0) as u32, height: height.round().max(1.0) as u32 };
            let Ok(fid) = self.insert_offscreen_view(bounds) else {
                if let Some(parent) = parent_of(self, id) {
                    parent.drop_child(child);
                }
                continue;
            };
            child.set_canvas_text_measurer(Some(canvas_paint::text_measurer()));
            child.set_media_can_play(Some(Box::new(media::can_play_type)));
            child.set_media_playback(self.media_backend.is_some());
            // The images its canvases draw: what the frame's own image loads
            // put in the engine's image store, as for a top-level page.
            child.set_canvas_image_loader(Some(canvas_paint::image_loader(self.lctx.image_manager.clone(), self.lctx.canvas_svgs.clone())));
            // What a top-level page's bindings are given at load, for the
            // frame's: the engine's selector matcher (without it script's
            // `querySelector` fell back to the bindings' own, which does not
            // look inside a shadow tree), the microtask cap, and the view's
            // interrupt word, so a stop reaches a script running in a frame.
            child.set_armed_max_job_iterations(armed_microtask_job_cap(&self.config));
            let lay = self.views.get(&fid).map(|view| view.lay.clone());
            child.set_selector_matcher(Rc::new(move |node, selector, checked| {
                let _focus = lay
                    .as_ref()
                    .filter(|_| selector.contains(":focus"))
                    .map(|lay| WalkFocusScope::enter(lay.focus_chain.borrow().clone(), lay.focus_visible.get()));
                SelectorMatcher.node_matches(node, selector, checked)
            }));
            if let Some(control) = self.views.get(&id).map(|view| view.control.clone()) {
                child.set_view_control(Some(control));
            }
            self.attach_editing(fid, &child);
            if let Some(frame) = self.views.get_mut(&fid) {
                frame.canvases = Some(child.canvas_source());
                frame.doc.url = Some(target.clone());
                frame.doc.document = Some(document.clone());
                frame.doc.script_policy = policy.clone();
                frame.announced_viewport = Some((bounds.width, bounds.height));
                // Not yet scanned for its markup frames: the first turn of
                // this view scans (`drive_frames` scans when the two differ),
                // so a frame's own `<iframe>` in its markup is requested.
                frame.frames_nav = frame.nav_id.wrapping_add(1);
            }
            // The frame's linked stylesheets, before its scripts and its
            // `load`, as a page's are before its own: what the parent's
            // `load` handler measures in the frame is styled (Chrome 148,
            // docs/diagnostics/2026-11-15/frame_style_cft148.json). A sheet
            // over the subresource budget lands on a live turn, as a page's.
            // Nothing of the page runs during this wait (the tree's one
            // loop is here), so the frame cannot be navigated under it; a
            // later request for the element drops this view and its sheets
            // with it. The wait ends at the subresource budget.
            match self.load_external_stylesheets_slotted(fid).await {
                Ok((links, fetched, late)) => {
                    if let Some(frame) = self.views.get_mut(&fid) {
                        frame.sheet_links = links;
                        frame.fetched_sheets = fetched;
                        frame.live_sheets = late;
                        frame.rebuild_link_sheets();
                    }
                }
                // The live turn's link check asks for them again.
                Err(e) => debug!(error = %e, "frames: the frame's stylesheets were not loaded before its scripts"),
            }
            // The child's classic scripts, in document order: none for an
            // adopted spare (above), whose written scripts ran in `write`.
            // The engine's own question (not a page script: nothing of it
            // is announced to the frame's page).
            let listed = if was_adopted {
                Ok(rustkit_js::JsValue::String("[]".into()))
            } else {
                child.evaluate(
                "JSON.stringify(Array.prototype.map.call(document.querySelectorAll('script'), function (s) { \
                   var t = (s.getAttribute('type') || '').trim().toLowerCase(); \
                   return [s.getAttribute('src'), s.textContent, t === 'module' ? 'module' : (t === '' || /javascript|ecmascript/.test(t)) ? 'classic' : '']; }))",
                )
            };
            let scripts: Vec<(Option<String>, String, String)> = match listed {
                Ok(rustkit_js::JsValue::String(json)) => serde_json::from_str(&json).unwrap_or_default(),
                _ => Vec::new(),
            };
            // Module scripts are deferred: after the classic ones, in order.
            let mut modules: Vec<(String, String)> = Vec::new();
            for (index, (src, text, kind)) in scripts.into_iter().enumerate() {
                if kind.is_empty() {
                    continue;
                }
                let is_module = kind == "module";
                let (source, name) = match src {
                    Some(src) => {
                        let Ok(url) = target.join(&src) else { continue };
                        if url.origin() != target.origin() {
                            continue;
                        }
                        let fetched = loader.fetch(referrer.get_for(url.clone(), RequestDestination::Script)).await;
                        match fetched {
                            Ok(response) if response.ok() => {
                                // What its `error` events may say, from where it was served in the end.
                                child.register_script(url.as_str(), url.as_str(), script_error_detail::of_response(Some(&target), &response));
                                (response.text().await.unwrap_or_default(), url.to_string())
                            }
                            _ => continue,
                        }
                    }
                    None => {
                        let name = if is_module { format!("{target}#inline-module-{}", index + 1) } else { format!("frame-inline#{}", index + 1) };
                        // The frame's own code.
                        child.register_script(&name, target.as_str(), false);
                        (text, name)
                    }
                };
                if is_module {
                    modules.push((name, source));
                    continue;
                }
                if let Err(e) = child.evaluate_named(&source, &name) {
                    debug!(error = %e, "frames: a child script threw");
                }
            }
            if !modules.is_empty() {
                // The module map and base are the runtime's: the frame's
                // graph is loaded with the frame's URL as base, then the
                // page's base is put back.
                child.set_module_base(target.as_str());
                for (url, source) in modules {
                    let Ok(handle) = child.begin_module(&url, &source) else { continue };
                    for _ in 0..64 {
                        let wanted = child.take_module_requests();
                        if wanted.is_empty() {
                            break;
                        }
                        for requested in wanted {
                            let outcome = match Url::parse(&requested) {
                                Ok(u) if u.origin() == target.origin() => {
                                    match loader.fetch(referrer.get_for(u.clone(), RequestDestination::Script)).await {
                                        Ok(response) if response.ok() => {
                                            let final_url = response.url.to_string();
                                            response
                                                .text()
                                                .await
                                                .map(|source| rustkit_js::FetchedModule { final_url, source })
                                                .map_err(|e| e.to_string())
                                        }
                                        Ok(response) => Err(format!("status {}", response.status.as_u16())),
                                        Err(e) => Err(e.to_string()),
                                    }
                                }
                                _ => Err("not same-origin with the frame".to_string()),
                            };
                            child.supply_module(&requested, outcome);
                        }
                    }
                    if let rustkit_js::ModuleState::Failed(why) | rustkit_js::ModuleState::Threw(why) = child.poll_module(&handle) {
                        debug!(module = %url, %why, "frames: a child module did not run");
                    }
                }
                if let Some(page) = &page_url {
                    child.set_module_base(page.as_str());
                }
            }
            if let Some(frame) = self.views.get_mut(&fid) {
                // The frame's first layout starts its animations: at the timeline's time now,
                // not at the tree clock's zero, before the frame was made (TIMELINE2).
                frame.doc.lay.animations.borrow_mut().clock_ms = child.animation_clock_ms();
                frame.doc.bindings = Some(child);
            }
            if let Err(e) = self.relayout_for(fid, RelayoutCause::InitialLoad) {
                debug!(error = %e, "frames: the frame's first layout failed");
            }
            if let Some(child) = self.views.get(&fid).and_then(|v| v.doc.live_bindings()) {
                let _ = child.fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Document, "DOMContentLoaded");
                let _ = child.fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, "DOMContentLoaded");
                let _ = child.fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, "load");
            }
            if let Some(view) = self.views.get_mut(&id) {
                view.frames.insert(request.node, FrameState { view: fid, url: target, scroll_index: Default::default() });
            }
            // The initial about:blank of a frame nothing listened to at
            // its insertion: Chrome fired that `load` inside the insertion,
            // so a handler set since must not hear it now.
            if !request.quiet {
                if let Some(parent) = parent_of(self, id) {
                    let _ = parent.frame_loaded(request.node, request.initial);
                }
            }
            changed = true;
        }
        if changed {
            if let Err(e) = self.relayout_for(id, RelayoutCause::Timer) {
                debug!(error = %e, "frames: the parent's layout after a frame change failed");
            }
        }
        if idle {
            self.refill_spare(id);
        }
    }

    /// Give view `id`'s document a spare child if it should hold one and does
    /// not (JETSTREAM-IFRAME-SYNC [R1]): a document that has frames, or is
    /// itself a frame, within the nesting cap. Built OFF the load path (Atlas
    /// ruling C, after the [R5] measurement: one spare is ~134 ms and ~13 MB):
    /// only on an idle frames turn (no request drained in it) after the
    /// document's window `load`, so never inside a load-path drain. A frame
    /// inserted by script before then attaches late (pinned by a test); a
    /// frameless page never pays for one. The spare is a
    /// child exactly as the drain makes one for an about:blank frame, and it
    /// belongs to this document: a navigation replaces the document's
    /// bindings, and the spare goes with them ([R2]).
    ///
    /// Every outcome is one `debug!` line on target `frames_spare`
    /// (`RUST_LOG=frames_spare=debug`), with `outcome` = `built`, or the
    /// early return's reason: what shows a page's spare work, or that it
    /// had none.
    pub(crate) fn refill_spare(&mut self, id: EngineViewId) {
        if !self.config.frame_spares {
            debug!(target: "frames_spare", outcome = "off");
            return;
        }
        let Some(view) = self.views.get(&id) else { return };
        let Some(parent) = view.doc.live_bindings() else { return };
        if parent.has_spare() {
            debug!(target: "frames_spare", outcome = "held");
            return;
        }
        if !parent.window_loaded() {
            debug!(target: "frames_spare", outcome = "before_load");
            return;
        }
        let ancestry = self.frame_ancestry_urls(id);
        let depth = ancestry.len();
        // SPARE-COST: a frame document gets one only while it shows
        // about:blank (JetStream's `#magic`, filled by script and read at
        // once; a spare's own spare). A URL document gets one once it has
        // frames, as a top-level page does: before that, its first frame
        // attaches at the drain. Every Speedometer workload is a frameless
        // URL document in a frame, and built a spare it never used.
        let blank = ancestry.first().is_none_or(|url| url.as_ref().is_none_or(|u| u.scheme() == "about"));
        let wanted = !view.frames.is_empty() || (depth > 1 && blank);
        if !wanted {
            debug!(target: "frames_spare", outcome = "not_wanted");
            return;
        }
        if depth >= MAX_FRAME_DEPTH {
            debug!(target: "frames_spare", outcome = "too_deep");
            return;
        }
        let started = std::time::Instant::now();
        let Ok(child) = parent.new_child() else { return };
        let built = Document::parse_html_scripted("<html><head></head><body></body></html>", self.config.javascript_enabled)
            .ok()
            .zip(Url::parse("about:blank").ok());
        let Some((document, blank)) = built else {
            parent.drop_child(child);
            return;
        };
        let bound = child
            .set_document(Rc::new(document))
            .and_then(|_| child.set_location(&blank))
            .and_then(|_| child.enable_net_bridge())
            .and_then(|_| child.enable_frames())
            // As the drain's frames do: a spare becomes a frame's realm.
            .and_then(|_| if self.config.webassembly { child.enable_webassembly() } else { Ok(()) });
        if bound.is_err() {
            parent.drop_child(child);
            return;
        }
        child.inherit_origin_from(parent);
        match parent.offer_spare(child) {
            Ok(true) => {
                debug!(target: "frames_spare", outcome = "built");
                use std::sync::atomic::Ordering::Relaxed;
                let built = SPARES_BUILT.fetch_add(1, Relaxed) + 1;
                let took = started.elapsed().as_micros() as u64;
                let us = SPARE_BUILD_US.fetch_add(took, Relaxed) + took;
                // Running totals, the stress harness's `frame_spares` (tools/stress/run.py, log_spares).
                info!("frames spare built: total {} in {:.1} ms", built, us as f64 / 1000.0);
            }
            Ok(false) => debug!(target: "frames_spare", outcome = "refused"),
            Err(e) => debug!(target: "frames_spare", outcome = "refused", error = %e),
        }
    }

    /// Drop the frame of iframe `node` of view `id`, if it has one: its
    /// offscreen view goes, and its realm with it.
    pub(crate) fn drop_frame(&mut self, id: EngineViewId, node: usize) -> bool {
        let Some(frame) = self.views.get_mut(&id).and_then(|v| v.frames.remove(&node)) else { return false };
        let child = self.views.remove(&frame.view).and_then(|mut v| v.doc.bindings.take());
        if let (Some(child), Some(parent)) = (child, self.views.get(&id).and_then(|v| v.doc.live_bindings())) {
            parent.drop_child(child);
        }
        true
    }

    /// The frames' own live turns, after the parent's frame requests: each
    /// frame's timers, animation frames, script network and relayouts. The
    /// parent is laid out again when a frame was (its paint includes the
    /// frame's).
    pub(crate) async fn pump_frames(&mut self, id: EngineViewId, elapsed_ms: u64, real_clock: bool) -> LivePump {
        let frames: Vec<EngineViewId> = self
            .views
            .get(&id)
            .map(|v| v.frames.values().map(|f| f.view).collect())
            .unwrap_or_default();
        let mut all = LivePump::default();
        for fid in frames {
            let turn = Box::pin(self.pump_live_on(fid, elapsed_ms, real_clock)).await;
            all.relaid_out |= turn.relaid_out;
            all.in_flight += turn.in_flight;
            all.next_timer_ms = match (all.next_timer_ms, turn.next_timer_ms) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        if all.relaid_out {
            // NO-MUTATION-RELAYOUT: the parent's paint includes its frames', and that is all that
            // changed: paint it again over its laid-out boxes. Anything else pending for it (a
            // mutation of its own, a resize) still takes the relayout.
            match self.repaint_over_layout(id) {
                Ok(true) => {}
                _ => {
                    if let Err(e) = self.relayout_for(id, RelayoutCause::Timer) {
                        debug!(error = %e, "frames: the parent's layout after a frame's failed");
                    }
                }
            }
        }
        all
    }

    /// NO-MUTATION-RELAYOUT: build view `id`'s display list again over the boxes it last laid out
    /// and paint it, with no build and no layout: what a parent needs when only its frames' paint
    /// changed (`display_list_for` splices each frame's current list in at its iframe). `false` when
    /// the view needs a relayout instead: nothing laid out yet, a relayout or restyle pending, or its
    /// size changed (the same guards as `paint_animation_frame`).
    pub(crate) fn repaint_over_layout(&mut self, id: EngineViewId) -> Result<bool, EngineError> {
        let Some(view) = self.views.get(&id) else {
            return Ok(false);
        };
        let (Some(_), Some(laid), Some(_)) = (view.laid_with.as_ref(), view.layout.clone(), view.display_list.as_ref())
        else {
            return Ok(false);
        };
        if !view.relayout_pending.is_empty() || view.pending_dirty.is_some() || view.pointer_restyle {
            return Ok(false);
        }
        let size = match view.headless_bounds {
            Some(b) => (b.width, b.height),
            None => match self.presenter.as_mut().map(|p| p.host_bounds(self.views[&id].viewhost_id)) {
                Some(Ok(b)) => (b.width, b.height),
                _ => return Ok(false),
            },
        };
        if self.views[&id].laid_with.as_ref().is_some_and(|w| w.size != size) {
            return Ok(false);
        }
        let display_list = self.display_list_for(id, &laid, ListBuild::ChildFrame);
        let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
        view.display_list = Some(Arc::new(display_list));
        view.animation_list_behind = false;
        // The images this list paints are the ones laid out, as for an animation frame.
        let planned = view.images_planned_for == view.frame_generation;
        view.frame_generation += 1;
        if planned {
            view.images_planned_for = view.frame_generation;
        }
        view.relayout_stats.layouts_skipped = view.relayout_stats.layouts_skipped.saturating_add(1);
        self.render(id)?;
        Ok(true)
    }

    /// One live turn of view `id` and, with nested browsing contexts on,
    /// of its frames first: what the page asked of its iframes is done,
    /// each frame takes its own turn, then the page takes its. What the
    /// frames still need joins the answer, because nothing else wakes the
    /// loop for them: a frame's next timer, its requests that are out, and a
    /// frame request the page made during this turn (a `load` handler that
    /// sets `src` again: Speedometer's runner between workloads) ask for the
    /// next turn at once. `real_clock`: see [`Self::pump_live_real`]; the
    /// tree's turn is on one clock, so its frames' turns take the same.
    pub(crate) async fn pump_live_on(&mut self, id: EngineViewId, elapsed_ms: u64, real_clock: bool) -> LivePump {
        self.spread_retirement(id);
        let out = self.pump_live_on_turns(id, elapsed_ms, real_clock).await;
        // A panic in this view's turn retires the views that share its runtime now, not at the next
        // pump: an input event into a frame in between must not run script in the panicked runtime.
        self.spread_retirement(id);
        out
    }

    pub(crate) async fn pump_live_on_turns(&mut self, id: EngineViewId, elapsed_ms: u64, real_clock: bool) -> LivePump {
        rustkit_flight::fr_event!(TurnStart, id.0, elapsed_ms, if real_clock { "real" } else { "live" });
        let _flight_end = FlightEndOnDrop(rustkit_flight::Kind::TurnEnd, id.0, std::time::Instant::now());
        // DOM-NODE-TABLE: the last turn's detached trees that only script holds go to their
        // tokens, so the next collection frees the ones script can no longer reach.
        if let Some(view) = self.views.get(&id) {
            // An image outside the document whose load is out has pending activity: its tree
            // stays strong until the load settles (it then leaves `detached`).
            if let Some(document) = view.document.as_ref() {
                let ids = view.lay.loaded_images.borrow().detached.iter().map(|&raw| rustkit_dom::NodeId::new(raw)).collect::<Vec<_>>();
                document.set_busy(ids);
            }
            if let Some(bindings) = view.doc.live_bindings() {
                bindings.sweep_nodes();
            }
        }
        // WEB-STORAGE-ORIGIN: another tab's `localStorage` writes, as this turn's first task.
        self.deliver_storage_events(id);
        // RAF-ONE-ROUND / CLOCK-AT-PRESENT / ANIM-UPDATE-ORDER: the tree's late rounds are the
        // frames of their turns' time, and animations update to that frame time before callbacks.
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.doc.live_bindings()) {
            if let Err(e) = bindings.set_one_round(true) {
                debug!(error = %e, "the one-round mark failed");
            }
        }
        let at = self.presample_animations(id, elapsed_ms);
        struct ResetPresampled;
        impl Drop for ResetPresampled {
            fn drop(&mut self) {
                PRESAMPLED_FRAME.with(|p| p.set(None));
                PRESAMPLED_PAINTED.with(|s| s.borrow_mut().clear());
            }
        }
        PRESAMPLED_FRAME.with(|p| p.set(at));
        let _reset_presampled = ResetPresampled;
        if !self.config.nested_contexts {
            return self.pump_live_turn(id, elapsed_ms, real_clock).await;
        }
        self.drive_frames(id).await;
        let has_frames = self.views.get(&id).is_some_and(|v| !v.frames.is_empty());
        // A frame's own frames are the tree's: only its top runs the timers.
        let is_frame = self.views.values().any(|v| v.frames.values().any(|f| f.view == id));
        if !has_frames || is_frame {
            let frames = self.pump_frames(id, elapsed_ms, real_clock).await;
            let mut out = self.pump_live_turn(id, elapsed_ms, real_clock).await;
            out.relaid_out |= frames.relaid_out;
            out.in_flight += frames.in_flight;
            out.next_timer_ms = match (out.next_timer_ms, frames.next_timer_ms) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            return self.frame_requests_wake(id, out);
        }
        // A frame tree is one event loop (HTML 8.1.7): one timer queue and
        // clock for every document in it (the page's lifecycle script shares
        // them), run from the page's turn alone. Each timer task is its own
        // evaluation, so its microtasks run before the next task, whichever
        // document set it; the frames' turns take no timers and do what
        // their documents' scripts asked of the network and of layout. The
        // turn's time is the tree's.
        let started = std::time::Instant::now();
        // The turn is one presented frame, so it runs one animation-frame round, however many
        // calls below run its parts (RAF-ONE-ROUND): a frame a late round's callbacks ask for,
        // due already, is the next turn's, not a second round in a sub-turn or the stop's.
        self.set_tree_turn(id, true);
        self.live_timer_cap = 0;
        let mut frames = self.pump_frames(id, 0, real_clock).await;
        self.live_timer_cap = 1;
        let mut out = self.pump_live_turn(id, elapsed_ms, real_clock).await;
        let mut stopped = false;
        while out.timers_ran > 0 && out.next_timer_ms == Some(0) {
            if started.elapsed() >= std::time::Duration::from_millis(LIVE_FRAME_MS) {
                stopped = true;
                break;
            }
            let turn = self.pump_live_turn(id, 0, real_clock).await;
            out.timers_ran += turn.timers_ran;
            out.requests += turn.requests;
            out.in_flight = turn.in_flight;
            out.relaid_out |= turn.relaid_out;
            out.next_timer_ms = turn.next_timer_ms;
            if turn.timers_ran == 0 {
                break;
            }
        }
        self.live_timer_cap = MAX_LIVE_TIMER_CALLBACKS;
        if stopped {
            // The turn's frame still comes (#776): the tree's due animation
            // frame callbacks run once before it returns.
            if let Some(bindings) = self.views.get(&id).and_then(|v| v.doc.live_bindings()) {
                // The callbacks are page script: the W-gate hold and the frame stage totals
                // charge their time to the script bucket, not to the turn's `other`.
                let _script = wgate::script_turn();
                if let Err(e) = bindings.run_animation_round(MAX_LIVE_TIMER_CALLBACKS) {
                    debug!(error = %e, "frames: the tree's animation round failed");
                }
            }
            out.yielded_for_frame = true;
        }
        self.set_tree_turn(id, false);
        // The frames lay out and send what this turn's tasks wrote and asked.
        self.live_timer_cap = 0;
        let after = self.pump_frames(id, 0, real_clock).await;
        self.live_timer_cap = MAX_LIVE_TIMER_CALLBACKS;
        merge_live(&mut frames, after);
        out.relaid_out |= frames.relaid_out;
        out.in_flight += frames.in_flight;
        out.next_timer_ms = match (out.next_timer_ms, frames.next_timer_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.frame_requests_wake(id, out)
    }

    /// ANIM-UPDATE-ORDER (one round a turn): when the turn `elapsed_ms` on will run an animation
    /// frame, update the animations of `id` and of its frames to that frame's time first, as HTML's
    /// update-the-rendering does before the animation frame callbacks, so a computed read in a
    /// callback (or in a task of the turn, whose timeline is that frame's) is the frame's value,
    /// and the frame's animation events reach script before the callbacks.
    /// The after-turn settle then has nothing left to draw unless script wrote. Returns the time.
    pub(crate) fn presample_animations(&mut self, id: EngineViewId, elapsed_ms: u64) -> Option<f64> {
        let at = self
            .views
            .get(&id)
            .and_then(|v| v.doc.live_bindings())
            .and_then(|b| b.turn_frame_at(elapsed_ms))?;
        let mut views = vec![id];
        if let Some(v) = self.views.get(&id) {
            views.extend(v.frames.values().map(|f| f.view));
        }
        for vid in views {
            {
                let Some(view) = self.views.get(&vid) else { continue };
                let mut anims = view.lay.animations.borrow_mut();
                if !anims.active() {
                    continue;
                }
                if at > anims.clock_ms {
                    anims.clock_ms = at;
                }
            }
            // Draw the frame at that time and send its animation and transition events, before
            // the round (Chrome 148: every event before its frame's rAF callbacks,
            // `anim_event_order_probe_cft148.json`); what their listeners write is laid out.
            let painted_before = self
                .views
                .get(&vid)
                .map_or(0, |v| v.relayout_stats.animation_frames_painted);
            if let Err(e) = self.settle_animations(vid) {
                debug!(error = %e, "the turn's animation update failed");
            }
            if self
                .views
                .get(&vid)
                .is_some_and(|v| v.relayout_stats.animation_frames_painted > painted_before)
            {
                PRESAMPLED_PAINTED.with(|s| {
                    s.borrow_mut().insert(vid);
                });
            }
        }
        Some(at)
    }

    /// Open or close the frame tree's turn on `id`'s timer queue (the tree's one).
    pub(crate) fn set_tree_turn(&self, id: EngineViewId, open: bool) {
        if let Some(bindings) = self.views.get(&id).and_then(|v| v.doc.live_bindings()) {
            if let Err(e) = bindings.set_tree_turn(open) {
                debug!(error = %e, open, "frames: the tree's turn mark failed");
            }
        }
    }

    /// A frame request the page made during this turn asks for the next
    /// turn at once (see [`Self::pump_live`]).
    pub(crate) fn frame_requests_wake(&self, id: EngineViewId, mut out: LivePump) -> LivePump {
        let asked = self
            .views
            .get(&id)
            .and_then(|v| v.doc.live_bindings())
            .is_some_and(|bindings| bindings.has_frame_requests());
        if asked {
            out.next_timer_ms = Some(0);
        }
        out
    }

    pub(crate) async fn pump_live_turn(&mut self, id: EngineViewId, elapsed_ms: u64, real_clock: bool) -> LivePump {
        debug_assert!(!serving(), "a live turn ran at a load's safe point");
        // The turn's instant: on the real clock its timers count from here, not from when the
        // timer slice begins after the turn's own work (CLOCK3 R1).
        let turn_began = std::time::Instant::now();
        let tracing = links_trace_on();
        if tracing {
            LINKS_TRACE.with(|t| {
                let mut v = t.get();
                if v[0].is_none() {
                    v[0] = Some(turn_began);
                }
                t.set(v);
            });
        }
        let _hold = wgate::hold("live_turn");
        let image_inputs = self.views.get(&id).map(|v| {
            (v.frame_generation, v.scroll_offset, rustkit_dom::mutation_generation())
        });
        let mut out = LivePump::default();
        // The window's size as of this turn, laid out once, before the
        // page's timers run and see it.
        match self.flush_pending_resize(id) {
            Ok(resized) => out.relaid_out = resized,
            Err(e) => debug!(?id, error = %e, "layout after a resize failed"),
        }
        // A yielding load parked `window` `load` on this view. One arrived
        // inserted script, then return, so the event loop can present.
        let tail_open = self
            .views
            .get(&id)
            .is_some_and(|view| view.load_tail.is_some());
        if tail_open {
            let _tail_js = install_load_script_js(
                &self.config,
                std::time::Duration::from_millis(self.config.script_budget_ms),
                id,
                false,
            );
            charge_load_script_js_in_work(&self.config);
            self.advance_load_tail(id).await;
        }
        // The turn that fired `load` ran the load's timer horizon.
        let defer_post_load_timers = tail_open
            && self
                .views
                .get(&id)
                .is_some_and(|view| view.doc.load_tail.is_none());
        let loader = self.loader.clone();
        let referrer = self.subresource_referrer(id);
        let live_timer_cap = self.live_timer_cap;
        let Some(view) = self.views.get_mut(&id) else {
            return out;
        };
        let _turn = rustkit_js::DiagTurn::enter("live");
        rustkit_js::set_diag_nav(view.nav_id);
        let Some(bindings) = view.doc.bindings.as_ref() else {
            return out;
        };
        if view.doc.script_retired {
            return out;
        }
        let policy = view.doc.script_policy.clone();
        let document = view.doc.url.clone();
        let inspector = view.inspector.clone();
        let live_requests = &mut view.doc.live_requests;
        let live_modules = &mut view.doc.live_modules;
        let live_modules_started = &mut view.doc.live_modules_started;
        // A module supplied this turn can ask for more, or for the network:
        // the next turn is due at once.
        let mut supplied_modules = false;
        let mut threw: Vec<(&str, ScriptOutcome)> = Vec::new();
        // One budget of JavaScript time for the script this turn runs.
        // Each callback arms the watchdog on its own. The waits between
        // them do not, and a wait cannot refuse a host call. This thread
        // is the window's: until 2026-10-12 a callback that did not end
        // held it for as long as it ran.
        // The allowance paces the turn (no callback starts once it is
        // spent); each execution is stopped at the live stop.
        let _js = install_script_js(
            std::time::Duration::from_millis(self.config.live_turn_budget_ms),
            self.config.live_script_stop_ms.map(|_| std::time::Duration::from_millis(live_stop_ms(&self.config))),
            self.config.interrupt_scripts_at_budget,
        );
        // Where in `threw` the error that unwound a stopped script is. The
        // stop has its own record, and the error reads as the loop limit's.
        let mut unwound = None;
        // Set when a frame's worth of real time passed between timer tasks.
        let frame_yield = std::cell::Cell::new(false);
        // A panic out of the page's script (a timer, a response handler, a module, a request take): the
        // context may be left mid-call, so nothing else runs script in it this turn or any later one (the
        // load paths stop at `poisoned`). The error is logged as a load-time panic is, and no timer is
        // due on a retired view.
        let mut net_panicked = false;
        macro_rules! retire_turn {
            () => {{
                view.doc.script_retired = true;
                for (source, outcome) in threw.drain(..) {
                    let record = ScriptRecord { source: source.to_string(), bytes: 0, elapsed_ms: 0, outcome };
                    inspector_glue::log_script(&mut view.doc.script_log, &view.inspector, record);
                }
                return out;
            }};
        }

        // Timers first: what they ask of the network is answered this turn.
        // Not on the turn that just fired `load`: that turn already ran the
        // load's timer horizon, and `elapsed_ms` includes time from before
        // `load`. While the tail is still open they run, as in Chrome, where
        // a timer does not wait for `load`. Until #730's fix they waited for
        // it: a `scroll` listener's debounce timer did not run while a news
        // page's inserted scripts arrived, and the rows it fills stayed white.
        //
        // Due timers are not drained for the whole turn. After about 16 ms
        // of wall time the turn returns so a frame can be published, and
        // the timers still due run on the next one. Both the content thread
        // and the flag-off live loop use this turn; a handful of timers
        // that finish inside the budget still run together, as before.
        let mut retired = false;
        let timer_stopped = if defer_post_load_timers {
            false
        } else {
            if tracing {
                LINKS_TRACE.with(|t| {
                    let mut v = t.get();
                    if v[1].is_none() {
                        v[1] = Some(std::time::Instant::now());
                    }
                    t.set(v);
                });
            }
            let (timers, timer_stopped) = with_script_js(bindings, || {
                let _job = rustkit_js::DiagJob::enter("timer");
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    #[cfg(test)]
                    timer_turn_tests_hook::before_timers();
                    let (ran, yielded) = if real_clock {
                        bindings.advance_real_timers_for_frame_since(
                            elapsed_ms,
                            live_timer_cap,
                            LIVE_FRAME_MS,
                            turn_began.elapsed().as_secs_f64() * 1000.0 + LIVE_FRACTION_MS.with(|f| f.get()),
                        )?
                    } else {
                        bindings.advance_timers_for_frame(elapsed_ms, live_timer_cap, LIVE_FRAME_MS)?
                    };
                    frame_yield.set(yielded);
                    Ok::<_, rustkit_bindings::BindingError>(ran)
                }))
            });
            match timers {
                Ok(Ok(ran)) => out.timers_ran = ran,
                Ok(Err(e)) => {
                    if timer_stopped {
                        unwound = Some(threw.len());
                    }
                    threw.push(("timers", ScriptOutcome::Threw(e.to_string())));
                }
                Err(_) => {
                    threw.push(("timers", ScriptOutcome::EngineFailed(EngineFailure::Panic)));
                    retired = true;
                }
            }
            if tracing {
                LINKS_TRACE.with(|t| {
                    let mut v = t.get();
                    v[2] = Some(std::time::Instant::now());
                    t.set(v);
                });
            }
            // What the timers threw or left rejected is theirs in the Inspector.
            inspector_glue::drain_errors(bindings, &view.inspector, "timers");
            timer_stopped
        };
        if retired {
            retire_turn!();
        }
        out.yielded_for_frame = frame_yield.get();
        // The animation clock is the document timeline as the timers left
        // it (TIMELINE2: the frame's time once this turn's frame ran), so
        // the layout below (and the one `settle_animations` makes) reads the
        // transitions at the time script animations read.
        // ANIM-UPDATE-ORDER: a turn whose animations were updated to its frame's time before its
        // round keeps that time when the frame's stamp is within a millisecond of it (the stamp
        // carries the clock's reads), so the settle below does not draw the same frame again.
        let clock = bindings.animation_clock_ms();
        view.doc.lay.animations.borrow_mut().clock_ms = turn_animation_clock(clock, PRESAMPLED_FRAME.with(|p| p.get()));
        // Whose script spent the budget: a timer's, or a response handler's
        // below.
        let spent_by_timers = timer_stopped;
        // MSE-M2: what the timers' appends did to an attached MediaSource reaches its
        // element now, before this turn's network answers run more script (Chrome 148
        // fires the metadata events right after the init segment's `updateend`, before
        // the next append: media_mse_cft148 append).
        if Self::poll_mse(&mut view.doc.media, bindings) {
            *view.doc.lay.media_sizes.borrow_mut() = view.doc.media.video_sizes();
        }
        // The frame the new data shows decodes before its readiness events fire: one
        // that does not decode takes them back (Chrome 148 decode_error).
        Self::show_mse(&mut view.doc.media, bindings);
        if Self::fire_media_events(&mut view.doc.media, bindings, id) > 0 {
            inspector_glue::drain_errors(bindings, &view.inspector, "media");
        }
        if let Some(policy) = policy {
            // Start what the page has asked for since the last turn. No turn
            // waits for an answer: this thread is the window's.
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bindings.take_net_requests())) {
                Ok(requests) => {
                    let deadline = tokio::time::Instant::now() + LIVE_REQUEST_TIMEOUT;
                    for request in requests {
                        let out = live_requests.len();
                        live_requests.push(script_net::start_live(
                            policy.clone(),
                            loader.clone(),
                            request,
                            deadline,
                            inspector.clone(),
                            out,
                        ));
                    }
                }
                Err(_) => {
                    threw.push(("network", ScriptOutcome::EngineFailed(EngineFailure::Panic)));
                    net_panicked = true;
                }
            }
            if net_panicked {
                retire_turn!();
            }
            // Delivery only: a timer a response handler sets runs on a later
            // turn, when its time has passed, and a request it makes starts
            // on the next.
            //
            // An answer is handed over only while the turn has JavaScript
            // budget left. The bridge forgets a request before it calls
            // the page's handler, so an answer handed to a turn that was
            // stopped (by a timer, or by the handler of the answer before
            // it) was lost: the handler's first host call was refused and
            // the request never finished (#666 review). What is not handed
            // over waits, in order, for the next turn. Callbacks shelved
            // when the load's script budget ran out are waiting here too.
            let _ = bindings.unshelve_net_requests();
            let mut answers = script_net::settle_live(live_requests, LIVE_NETWORK_SLICE)
                .await
                .into_iter();
            while !net_panicked && !script_js_exhausted() && !script_js_resume_would_be_stopped() {
                let Some((request_id, outcome)) = answers.next() else {
                    break;
                };
                out.requests += 1;
                script_net::log_live_handoff(&outcome, "delivered");
                let (delivered, stopped) = with_script_js(bindings, || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        #[cfg(test)]
                        timer_turn_tests_hook::at("deliver");
                        bindings.deliver_net_response(request_id, outcome)
                    }))
                });
                match delivered {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => {
                        if stopped {
                            unwound = Some(threw.len());
                        }
                        threw.push(("network", ScriptOutcome::Threw(e.to_string())));
                    }
                    Err(_) => {
                        threw.push(("network", ScriptOutcome::EngineFailed(EngineFailure::Panic)));
                        net_panicked = true;
                    }
                }
            }
            if net_panicked {
                retire_turn!();
            }
            for (at, answer) in answers.enumerate() {
                script_net::log_live_handoff(&answer.1, "parked");
                live_requests.insert(at, Box::pin(std::future::ready(answer)));
            }
            out.in_flight = live_requests.len();
            // A fetch queued while a response was delivered (a beacon in
            // the same task as `location.href` or `link.click()`) is not
            // in the take above. Start it before this turn returns. The
            // next command may replace the document, and a request that
            // is still only queued is dropped with it. Chrome starts a
            // plain `fetch` before the navigation commits and aborts the
            // response; this is that fetch, not `sendBeacon` or
            // `keepalive`. The completed body waits for a later turn, and
            // a navigation drops it.
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bindings.take_net_requests())) {
                Ok(requests) if !requests.is_empty() => {
                    let deadline = tokio::time::Instant::now() + LIVE_REQUEST_TIMEOUT;
                    for request in requests {
                        let out = live_requests.len();
                        live_requests.push(script_net::start_live(
                            policy.clone(),
                            loader.clone(),
                            request,
                            deadline,
                            inspector.clone(),
                            out,
                        ));
                    }
                    let handed =
                        script_net::settle_live(live_requests, LIVE_HANDOFF_SLICE).await;
                    for (at, answer) in handed.into_iter().enumerate() {
                        script_net::log_live_handoff(&answer.1, "handed off");
                        live_requests.insert(at, Box::pin(std::future::ready(answer)));
                    }
                    out.in_flight = live_requests.len();
                }
                Ok(_) => {}
                Err(_) => {
                    threw.push(("network", ScriptOutcome::EngineFailed(EngineFailure::Panic)));
                    net_panicked = true;
                }
            }
            if net_panicked {
                retire_turn!();
            }
            // The modules a dynamic `import()` asked for, the same way: an
            // answer that has come is supplied while the turn has budget,
            // and what the page asks for now is started, never waited for.
            // Until #727's second hold a turn fetched them inside itself for
            // up to two seconds (`LIVE_NETWORK_BUDGET`, now gone) and failed the
            // import as timed out.
            if let Some(document) = document.as_ref() {
                let mut arrived = script_net::settle_live(live_modules, LIVE_NETWORK_SLICE)
                    .await
                    .into_iter();
                while !script_js_exhausted() && !script_js_resume_would_be_stopped() {
                    let Some((url, outcome)) = arrived.next() else {
                        break;
                    };
                    out.requests += 1;
                    supplied_modules = true;
                    let (supplied, _) = with_script_js(bindings, || {
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            #[cfg(test)]
                            timer_turn_tests_hook::at("module");
                            bindings.supply_module(&url, outcome)
                        }))
                    });
                    if supplied.is_err() {
                        threw.push(("network", ScriptOutcome::EngineFailed(EngineFailure::Panic)));
                        net_panicked = true;
                        break;
                    }
                }
                if net_panicked {
                    retire_turn!();
                }
                for (at, module) in arrived.enumerate() {
                    live_modules.insert(at, Box::pin(std::future::ready(module)));
                }
                // With its budget gone, the requests stay with the page
                // for the next turn.
                if !script_js_exhausted() {
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bindings.take_module_requests())) {
                        Ok(urls) => live_modules.extend(script_net::start_live_modules(
                            &policy,
                            &loader,
                            urls,
                            document,
                            tokio::time::Instant::now() + LIVE_REQUEST_TIMEOUT,
                            live_modules_started,
                            &inspector,
                        )),
                        Err(_) => {
                            threw.push(("network", ScriptOutcome::EngineFailed(EngineFailure::Panic)));
                            net_panicked = true;
                        }
                    }
                    if net_panicked {
                        retire_turn!();
                    }
                }
                out.in_flight += live_modules.len();
            }
            // Scripts the page inserted, including one whose fetch is still
            // out. A turn does not wait a fetch out and does not drop it.
            // The fetch runs on its own thread, at most a few at a time; a
            // finished body is queued, and this turn runs it when its fetch
            // has finished (in insertion order only when `async` was set
            // false), then fires `load` or `error`. The arrival woke the
            // loop. Nothing here polls, and the fetch is not part of
            // `in_flight`. A turn whose JavaScript budget is already spent
            //             only enqueues.
            // The open tail already ran its one script for this turn.
            if view.doc.load_tail.is_none() {
                let inserted = view.doc.live_inserted.clone();
                let execute = !script_js_exhausted();
                let found = script_net::drive_inserted_scripts(
                    bindings,
                    loader.clone(),
                    &referrer,
                    &inspector,
                    &inserted,
                    tokio::time::Instant::now(),
                    execute,
                )
                .await;
                out.requests += found.requests;
                threw.extend(found.threw.into_iter().map(|message| ("network", ScriptOutcome::Threw(message))));
                if found.poisoned {
                    threw.push(("network", ScriptOutcome::EngineFailed(EngineFailure::Panic)));
                    net_panicked = true;
                }
                for record in found.records {
                    if view.doc.script_log.len() < MAX_LIVE_SCRIPT_RECORDS {
                        inspector_glue::log_script(&mut view.doc.script_log, &view.inspector, record);
                    }
                }
                if net_panicked {
                    retire_turn!();
                }
            }
        }
        let stopped_in = if spent_by_timers { "timers" } else { "network" };
        // A turn that ran out of JavaScript budget held work back (answers,
        // modules, the timers behind the one that was stopped): the next
        // is due. Network time does not count, and with interruption off
        // a long callback is not stopped, but it does spend the budget.
        let held_back = script_js_exhausted();
        let stopped = script_js_stopped().then(|| {
            record_stopped_script(
                &self.config,
                bindings,
                stopped_in,
                script_js_stopped_ms(),
                take_script_js_overrun(),
            )
        });
        if let Some(at) = unwound.filter(|_| stopped.is_some()) {
            threw.remove(at);
        }
        let reported = bindings.take_reported_errors();
        inspector_glue::drain_quiet(bindings, &view.inspector, "network");
        out.next_timer_ms = if held_back || out.yielded_for_frame || supplied_modules {
            Some(0)
        } else {
            bindings.next_timer_delay()
        };
        out.next_timer_exact_us = if out.next_timer_ms.is_some_and(|ms| ms > 0) {
            bindings.next_timer_delay_exact().map(|ms| (ms * 1000.0).ceil() as u64)
        } else {
            None
        };
        view.doc.script_log.extend(stopped);
        let threw = threw
            .into_iter()
            .chain(reported.into_iter().map(|message| ("timers", ScriptOutcome::Threw(message))));
        for (source, outcome) in threw {
            if view.doc.script_log.len() >= MAX_LIVE_SCRIPT_RECORDS {
                // The log is full; the Inspector's buffer bounds itself (the
                // page's errors reached it from their reports above).
                if let ScriptOutcome::EngineFailed(failure) = &outcome {
                    inspector_glue::engine_error(&view.inspector, failure, source);
                }
                continue;
            }
            let record = ScriptRecord {
                source: source.to_string(),
                bytes: 0,
                elapsed_ms: 0,
                outcome,
            };
            inspector_glue::log_script(&mut view.doc.script_log, &view.inspector, record);
        }

        match self.flush_script_dom_writes(id, Some(RelayoutCause::Timer)) {
            // Or the resize above already did.
            Ok(relaid_out) => out.relaid_out |= relaid_out,
            Err(e) => debug!(?id, error = %e, "relayout after a live turn failed"),
        }
        // Running transitions: a frame of theirs, their events, and the
        // next turn no later than the next frame.
        match self.settle_animations(id) {
            Ok(relaid_out) => out.relaid_out |= relaid_out,
            Err(e) => debug!(?id, error = %e, "relayout for animations failed"),
        }
        // The frame this turn publishes moved what is under a still
        // pointer: `:hover` follows it (CH2.E15).
        self.update_hover_after_layout(id);
        if self
            .views
            .get(&id)
            .is_some_and(|view| view.lay.animations.borrow().active() || view.media.busy())
        {
            out.next_timer_ms = Some(out.next_timer_ms.map_or(LIVE_FRAME_MS, |ms| ms.min(LIVE_FRAME_MS)));
        }
        // What the callbacks added may show images the load never saw. Their
        // fetch starts here and no turn waits for it (until 2026-10-05 this
        // one did, for as long as the slowest image took). So may a layout
        // since the last turn that this loop did not make: until 2026-10-22
        // an image an IntersectionObserver gave its `src` while the user
        // scrolled (`scroll_view` lays out what the page's observers write)
        // was never fetched on a page whose timers had gone quiet, and the
        // rows it filled stayed white.
        let unplanned = self
            .views
            .get(&id)
            .is_some_and(|v| v.images_planned_for != v.frame_generation);
        // A `src` script wrote starts that image's load over (E54), also
        // with no layout to show for it: the same value again, or an image
        // that is in no document.
        let rewritten = self.note_image_writes(id);
        // A script scroll reports a visual change through relaid_out even
        // when the page still uses the exact same DOM and display list.
        // Reuse its image plan in that case. Observer writes, new layouts
        // and explicit src writes still take the normal discovery path.
        let scroll_only = image_inputs.is_some_and(|(generation, offset, dom)| {
            self.views.get(&id).is_some_and(|v| {
                offset != v.scroll_offset && generation == v.frame_generation && dom == rustkit_dom::mutation_generation()
            })
        });
        if (out.relaid_out && !scroll_only) || unplanned || rewritten {
            if let Some(view) = self.views.get_mut(&id) {
                view.images_planned_for = view.frame_generation;
            }
            match self.plan_image_loads(id, true) {
                Ok(Some(plan)) if !plan.is_empty() => {
                    if let Some(view) = self.views.get_mut(&id) {
                        view.live_images.extend(Self::start_planned_images(plan));
                    }
                }
                Ok(_) => {}
                Err(e) => debug!(?id, error = %e, "Failed to look for images added by live page scripts"),
            }
        }
        // Stylesheet links the page's scripts inserted, moved, changed or
        // removed (CH2.E20): looked for on the first turn of the document
        // and after every layout, as images are. A new URL is fetched like
        // a late load sheet below; a changed link list restyles now.
        if self
            .views
            .get(&id)
            .is_some_and(|v| v.sheets_checked_for != Some(v.frame_generation))
            && self.sync_stylesheet_links(id)
        {
            match self.relayout_for(id, RelayoutCause::Other("stylesheet links changed")) {
                Ok(()) => out.relaid_out = true,
                Err(e) => debug!(?id, error = %e, "relayout after a stylesheet link change failed"),
            }
        }
        // Stylesheets that missed the load's budget (Z row S6) or that a
        // script's link asked for: each lands under its URL and the sheets
        // are rebuilt in link order, then the page restyles.
        let late_sheets = match self.views.get_mut(&id) {
            Some(view) => script_net::settle_live(&mut view.live_sheets, LIVE_NETWORK_SLICE).await,
            None => Vec::new(),
        };
        let mut sheets_arrived = 0;
        // SHEET-ADD-SCOPED-RESTYLE B: whether every sheet that arrived can
        // style no element here (`sheet_styles_nothing`), and none replaced
        // a sheet the page had under its URL.
        let mut styles_nothing = true;
        let viewport = self.view_viewport(id);
        if let Some(view) = self.views.get_mut(&id) {
            for (url, sheet) in late_sheets {
                if sheet.is_some() && view.sheet_links.iter().any(|link| link.url == url) {
                    sheets_arrived += 1;
                    let replaced = view.fetched_sheets.get(&url).is_some_and(Option::is_some);
                    styles_nothing &= !replaced && sheet.as_ref().is_some_and(|s| sheet_styles_nothing(s, viewport));
                }
                view.fetched_sheets.insert(url, sheet);
            }
            if sheets_arrived > 0 {
                view.rebuild_link_sheets();
            }
        }
        if sheets_arrived > 0 {
            info!(count = sheets_arrived, "Applied external stylesheets that arrived after the load");
            let fonts = self.load_local_web_fonts(id);
            if fonts > 0 {
                debug!(count = fonts, "Loaded web fonts from late stylesheets");
            }
            // A face that loaded changes text; anything else such a sheet
            // holds changes no element's style, so the page stays as built.
            // The next build takes the new sheet list as any build does.
            if styles_nothing && fonts == 0 {
                info!(count = sheets_arrived, "Late stylesheets style nothing here: no restyle");
            } else {
                match self.relayout_for(id, RelayoutCause::StylesheetLoaded) {
                    Ok(()) => out.relaid_out = true,
                    Err(e) => debug!(?id, error = %e, "relayout after late stylesheets failed"),
                }
            }
        }
        // YAHOO-Y1: each stylesheet link whose sheet has an outcome fires
        // `load` (a sheet) or `error` (a failed fetch or parse) once, as
        // HTML's link fetch does. webpack settles a route's CSS chunk only
        // from these, with no timeout.
        out.relaid_out |= self.fire_sheet_link_events(id);
        let fetched = match self.views.get_mut(&id) {
            Some(view) => script_net::settle_live(&mut view.live_images, LIVE_NETWORK_SLICE).await,
            None => Vec::new(),
        };
        let mut arrived = 0;
        for images in fetched {
            arrived += self.keep_fetched_images(id, images);
        }
        if arrived > 0 {
            info!(count = arrived, "Loaded images added by live page scripts");
            match self.relayout_for(id, RelayoutCause::ImageLoaded { count: arrived }) {
                Ok(()) => out.relaid_out = true,
                Err(e) => debug!(?id, error = %e, "relayout after live images failed"),
            }
            // An arrival shows no image the page did not already ask for.
            if let Some(view) = self.views.get_mut(&id) {
                view.images_planned_for = view.frame_generation;
            }
        }
        // Images that settled (E54, LAT9-r1): each `<img>` whose image is
        // in hears `load`; for one that failed, the old image of a swapped
        // `src` goes and the element hears `error`. What a listener wrote
        // may name images of its own (the real `src`, a fallback).
        let (image_layout, more_image_events) = self.settle_image_events(id);
        if more_image_events {
            // The rest are due at once, after the frame this turn made.
            out.yielded_for_frame = true;
            out.next_timer_ms = Some(0);
        }
        if image_layout {
            out.relaid_out = true;
            if let Some(view) = self.views.get_mut(&id) {
                view.images_planned_for = view.frame_generation;
            }
            match self.plan_image_loads(id, true) {
                Ok(Some(plan)) if !plan.is_empty() => {
                    if let Some(view) = self.views.get_mut(&id) {
                        view.live_images.extend(Self::start_planned_images(plan));
                    }
                }
                Ok(_) => {}
                Err(e) => debug!(?id, error = %e, "Failed to look for images an image listener added"),
            }
        }
        // MEDIA-AVF: media elements' loading (media.rs), and their players' answers.
        let media = self.settle_media(id).await;
        if media.resized {
            match self.relayout_for(id, RelayoutCause::Other("media metadata")) {
                Ok(()) => out.relaid_out = true,
                Err(e) => debug!(?id, error = %e, "relayout after media metadata failed"),
            }
        } else if media.new_frames {
            // A new video frame changes no box: present it with no build (§3.3).
            if let Err(e) = self.present_video_frame(id) {
                debug!(?id, error = %e, "video frame present failed");
            }
        }
        if let Some(view) = self.views.get(&id) {
            out.in_flight += view.live_images.len() + view.live_sheets.len() + view.live_media.len();
        }
        if out.timers_ran > 0 || out.requests > 0 {
            debug!(?id, ?out, "Live turn");
        }
        out
    }

}
