use super::*;

/// What a view's last presented frame was drawn from: the frame is drawn
/// again when any of it no longer holds.
pub(crate) struct PresentedFrame {
    /// `ViewState::frame_generation` of the display list it drew.
    pub(crate) generation: u64,
    pub(crate) scroll_offset: (f32, f32),
    pub(crate) surface: (u32, u32),
    /// Images the display list names that were not in the cache yet.
    pub(crate) missing_images: Vec<Url>,
    pub(crate) at: std::time::Instant,
}

/// A frame older than this is drawn again at the next wake, changed or
/// not, so that an input to the frame this bookkeeping does not know about
/// costs a second of staleness and not a stuck window.
pub(crate) const PRESENTED_FRAME_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(1);

/// SKIP-IDENTICAL-RENDER: whether `next`, a new commit, is the frame already on screen. `shown` is what
/// was presented and `previous` the commit it was drawn from. True only when everything the frame is
/// drawn from is known and equal: the document, scroll, viewport, background, popup state and the
/// display list's commands, with no image the presented frame missed that has `arrived` since, and no
/// video or GPU canvas named in the list (their content changes under a key the list names unchanged).
/// Fonts: a web face that loads changes the shaped runs, so the list. Anything else (a resize, an input
/// this does not know) is the presented frame's own bookkeeping: [`Engine::frame_is_current`] and the
/// one-second refresh draw it.
pub(crate) fn same_frame(
    previous: &presenter::FrameCommit,
    shown: &PresentedFrame,
    next: &presenter::FrameCommit,
    arrived: impl Fn(&Url) -> bool,
) -> bool {
    let (Some(old), Some(new)) = (previous.list.as_deref(), next.list.as_deref()) else {
        return false;
    };
    shown.generation == previous.generation
        && shown.scroll_offset == previous.scroll_offset
        && previous.nav_generation == next.nav_generation
        && previous.scroll_offset == next.scroll_offset
        && previous.max_scroll_offset == next.max_scroll_offset
        && previous.laid_out_for == next.laid_out_for
        && previous.canvas == next.canvas
        && previous.modal_popup == next.modal_popup
        && previous.root_scrollbar == next.root_scrollbar
        && previous.web_fonts.same_as(&next.web_fonts)
        && !shown.missing_images.iter().any(|url| arrived(url))
        && (std::ptr::eq(old, new) || (!old.commands.is_panel_edit()
            && !new.commands.is_panel_edit() && old.commands == new.commands))
        && (new.commands.is_panel_edit() || !new.commands.iter().any(names_live_content))
}

/// A list command whose pixels live outside the list, under a key it names unchanged while they move.
pub(crate) fn names_live_content(cmd: &rustkit_layout::DisplayCommand) -> bool {
    use rustkit_layout::DisplayCommand as C;
    match cmd {
        C::Image { url, .. } | C::BackgroundImage { url, .. } | C::MaskedColor { url, .. } => {
            media::is_video_key(url) || canvas_paint::is_gpu_key(url)
        }
        _ => false,
    }
}

impl Engine {
    /// Render a view (public API for continuous rendering: the chrome's
    /// render path and the capture tool). A W-gate entry like the
    /// app's other draws (`render_views`).
    pub fn render_view(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        let _hold = wgate::hold("render_view");
        self.update_hover_after_layout(id);
        let rendered = self.render(id);
        rustkit_flight::fr_event!(FrameCommit, id.0, 0u64, if rendered.is_ok() { "" } else { "failed" });
        rendered
    }

    /// Render all views.
    pub fn render_all_views(&mut self) {
        self.render_views(false);
    }

    /// Render the views whose frame would differ from the one they last
    /// presented, and return how many were drawn. This is the call for an
    /// event loop that wakes for more than the page (a mouse move, the
    /// browser's own UI): executing a display list of a few hundred
    /// thousand commands at every wake held a core for as long as anything
    /// moved.
    pub fn render_changed_views(&mut self) -> usize {
        self.render_views(true)
    }


    /// A navigation of view `id` to `host` begins (LAT1b/LAT1c): the hold
    /// summary starts a new visit, the commits are tagged with the host,
    /// and inputs made on the document being left are not charged to the
    /// new document's first frame.
    pub(crate) fn begin_view_visit(&mut self, id: EngineViewId, host: Option<&str>) {
        wgate::begin_visit(id.raw(), host);
        self.retire_pending_inputs(id);
        if let Some(view) = self.views.get_mut(&id) {
            let host = host.unwrap_or("-");
            if &*view.visit_host != host {
                view.visit_host = Arc::from(host);
            }
        }
    }

    /// The presenter's newest commit for view `id` (tests and the shell's
    /// diagnostics): its generation and the display list it holds alive.
    pub fn latest_commit(&self, id: EngineViewId) -> Option<&FrameCommit> {
        if let Some(presenter) = self.presenter.as_ref() {
            presenter.latest(id)
        } else {
            self.page_commits.get(&id)
        }
    }

    /// Whether the frame `id` last presented is still the frame a render
    /// would draw: the same display list, scroll offset and surface size,
    /// no image arrived that it was drawn without, and not older than
    /// `PRESENTED_FRAME_MAX_AGE`.
    pub(crate) fn frame_is_current(&self, id: EngineViewId) -> bool {
        let Some(view) = self.views.get(&id) else { return false };
        let Some(frame) = view.presented.as_ref() else { return false };
        frame.generation == view.frame_generation
            && frame.scroll_offset == view.scroll_offset
            && view.pending_resize.is_none()
            && self
                .presenter
                .as_ref()
                .and_then(|presenter| presenter.surface_size(view.viewhost_id).ok())
                == Some(frame.surface)
            && !frame
                .missing_images
                .iter()
                .any(|url| self.lctx.image_manager.is_cached(url))
            && frame.at.elapsed() < PRESENTED_FRAME_MAX_AGE
    }

    pub(crate) fn render_views(&mut self, only_changed: bool) -> usize {
        let _hold = wgate::hold(if only_changed { "render_changed" } else { "render_all" });
        let view_ids: Vec<_> = self.views.keys().copied().collect();
        let mut drawn = 0;
        for id in view_ids {
            // The frame starts with the hover update (CH2.E15), which may
            // restyle what it then draws.
            self.update_hover_after_layout(id);
            if only_changed && self.frame_is_current(id) {
                // The drain that noted an input is over and the frame did
                // not move: that input is not charged to a later frame.
                self.retire_pending_inputs(id);
                continue;
            }
            drawn += 1;
            let result = self.render(id);
            self.presenter
                .as_mut()
                .unwrap()
                .note_render_result(id, &result);
        }
        drawn
    }

    /// Draw view `id` as a transparent surface (CH3.A3c): its frames clear
    /// to (0, 0, 0, 0), not to the page's canvas, so whatever its document
    /// does not paint shows the views below it; colour is premultiplied.
    /// The RustKit chrome stacked over the page sets this. Off by default.
    pub fn set_view_transparent(&mut self, id: EngineViewId, transparent: bool) -> Result<(), EngineError> {
        let view = self.views.get_mut(&id).ok_or(EngineError::ViewNotFound(id))?;
        let viewhost_id = view.viewhost_id;
        view.presented = None;
        if let Some(presenter) = self.presenter.as_mut() {
            presenter.set_transparent(viewhost_id, transparent);
        }
        Ok(())
    }

    /// Render view `id` and read its headless texture back as RGBA, alpha
    /// kept (tests).
    #[cfg(test)]
    pub(crate) fn frame_rgba(&mut self, id: EngineViewId) -> Result<(u32, u32, Vec<u8>), EngineError> {
        self.render(id)?;
        let viewhost_id = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?.viewhost_id;
        self.presenter.as_ref().unwrap().read_headless_rgba(viewhost_id)
    }

    /// Bring deferred offscreen animation paint up to date before a
    /// scroll, capture, popup or display-list export can expose it.
    pub(crate) fn catch_up_animation_list(&mut self, id: EngineViewId) {
        if !self.views.get(&id).is_some_and(|view| view.animation_list_behind) {
            return;
        }
        let Some(laid) = self.views.get(&id).and_then(|view| view.layout.clone()) else {
            return;
        };
        let display_list = self.display_list_for(id, &laid, ListBuild::CatchUp);
        if let Some(view) = self.views.get_mut(&id) {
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

    /// Capture a frame from a view to a PPM file.
    ///
    /// This renders the current display list to an offscreen texture and saves it.
    /// This is useful for deterministic testing and visual debugging.
    /// The output is a PPM file (simple portable format).
    pub fn capture_frame(&mut self, id: EngineViewId, path: &str) -> Result<(), EngineError> {
        self.catch_up_animation_list(id);
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        let viewhost_id = view.viewhost_id;
        let display_list = view.display_list.clone();

        info!(?id, path, "Capturing frame");

        self.presenter
            .as_mut()
            .unwrap()
            .capture_frame(viewhost_id, display_list.as_deref(), path)
    }


    /// Batch sizes and stack depths of the last frame (shell diagnostics /
    /// screenshot harness).
    pub fn get_render_stats(&self) -> RenderStats {
        self.presenter
            .as_ref()
            .expect("render stats")
            .render_stats()
    }

    /// The renderer, for tests that read its caches (glyph atlas resets,
    /// uploaded images).
    #[cfg(test)]
    pub(crate) fn renderer_mut(&mut self) -> Option<&mut rustkit_renderer::Renderer> {
        self.presenter.as_mut().unwrap().renderer_mut()
    }

    /// Render a view's current display list to `output_path` as PNG (plus a
    /// JSON sidecar) and return the capture metadata.
    #[cfg(windows)]
    pub fn capture_view_screenshot(
        &mut self,
        id: EngineViewId,
        output_path: &std::path::Path,
    ) -> Result<ScreenshotMetadata, EngineError> {
        self.catch_up_animation_list(id);
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        let display_list = view.display_list.as_deref();
        let viewhost_id = view.viewhost_id;

        let bounds = if let Some(headless_bounds) = view.headless_bounds {
            headless_bounds
        } else {
            self.presenter.as_mut().unwrap().host_bounds(viewhost_id)?
        };

        self.presenter
            .as_mut()
            .unwrap()
            .capture_screenshot(bounds, display_list, output_path)
    }

    /// Get the native window handle (HWND) for a view.
    #[cfg(windows)]
    pub fn get_view_hwnd(&self, id: EngineViewId) -> Result<HWND, EngineError> {
        let view = self.views.get(&id).ok_or(EngineError::ViewNotFound(id))?;
        self.presenter
            .as_ref()
            .expect("hwnd")
            .hwnd(view.viewhost_id)
    }

    /// Whether `id` is a frame's document (nested browsing contexts): a view some other view lists
    /// among its frames.
    pub(crate) fn is_frame_view(&self, id: EngineViewId) -> bool {
        self.views.values().any(|view| view.frames.values().any(|frame| frame.view == id))
    }

    /// Render a view (internal).
    #[tracing::instrument(skip(self), fields(view_id = ?id))]
    pub(crate) fn render(&mut self, id: EngineViewId) -> Result<(), EngineError> {
        self.render_step(id, None)
    }

    pub(crate) fn render_step(&mut self, id: EngineViewId, step: Option<WheelStep>) -> Result<(), EngineError> {
        let _span = tracing::info_span!("render", ?id).entered();
        let _render_time = time_stage(Stage::Render);

        // Glyph rasterization resolves family names too; another view may
        // have laid out since this one did.
        self.install_web_fonts(id);

        // IDLE-RELAYOUT F1: what is drawn now (a scroll, a resize) shows the
        // boxes animation frames out of view moved.
        self.catch_up_animation_list(id);

        // The page side's part of a frame: a commit, when its frame moved
        // since the presenter's newest one (a new display list or scroll
        // offset). A draw for any other reason (a new surface size, an
        // image that arrived, the one-second refresh) presents the commit
        // the presenter already holds.
        let (viewhost_id, is_headless, mut commit, log) = {
            let view = self
                .views
                .get_mut(&id)
                .ok_or(EngineError::ViewNotFound(id))?;
            let canvas = view
                .layout
                .as_ref()
                .map(|root| {
                    let color = root.style.background_color;
                    if color.a > 0.0 {
                        color.to_f64_array()
                    } else {
                        [1.0, 1.0, 1.0, 1.0]
                    }
                })
                .unwrap_or([1.0, 1.0, 1.0, 1.0]);
            let commit = FrameCommit {
                generation: view.frame_generation,
                nav_generation: view.nav_id,
                list: devtools::with_highlight(
                    view.display_list.clone(),
                    view.layout.as_deref(),
                    view.devtools_highlight,
                ),
                wheel: if self.presenter.is_none() && !view.app_owned {
                    WheelFrame::for_page(view, self.page_commits.get(&id), step)
                } else {
                    WheelFrame::default()
                },
                root_scrollbar: root_scrollbar_overlay(
                    view.layout.as_deref(),
                    view.laid_with.as_ref().map_or((0, 0), |w| w.size),
                    view.scroll_offset,
                    view.max_scroll_offset,
                ),
                scroll_offset: view.scroll_offset,
                max_scroll_offset: view.max_scroll_offset,
                laid_out_for: view.laid_with.as_ref().map_or((0, 0), |w| w.size),
                inputs: std::mem::take(&mut view.input_pending),
                inputs_unpresented: std::mem::take(&mut view.inputs_unpresented),
                visit: wgate::VisitTag {
                    view: id.raw(),
                    host: Arc::clone(&view.visit_host),
                    chrome: view.app_owned,
                    nav: view.nav_id,
                },
                canvas,
                modal_popup: view.lay.select_popup.borrow().is_some(),
                // Installed for this view just above.
                web_fonts: rustkit_layout::webfonts::current(),
                // Filled below when the commit is a frame to draw.
                page_work: None,
            };
            let log = frame_log::enabled().then(|| (view.app_owned, view.url.clone()));
            (view.viewhost_id, view.headless_bounds.is_some(), commit, log)
        };
        let previous = if self.presenter.is_some() {
            self.presenter
                .as_ref()
                .and_then(|presenter| presenter.latest(id))
                .map(|previous| {
                    (
                        previous.nav_generation,
                        previous.generation,
                        previous.scroll_offset,
                    )
                })
        } else {
            self.page_commits.get(&id).map(|previous| {
                (
                    previous.nav_generation,
                    previous.generation,
                    previous.scroll_offset,
                )
            })
        };
        // A new document can land on the same generation the previous one
        // used. The navigation is part of the frame's identity, or that
        // document's display list is never stored.
        let moved = previous.map_or(true, |(nav, generation, scroll)| {
            nav != commit.nav_generation
                || generation != commit.generation
                || scroll != commit.scroll_offset
        });
        // SKIP-IDENTICAL-RENDER: a new commit that is the frame on screen (a timer's relayout that
        // changed nothing) is committed, and what was presented becomes this generation's, undrawn.
        // The presented frame keeps its time, so the one-second refresh still draws it.
        let identical = moved
            && self.presenter.is_some()
            && match (
                self.presenter.as_ref().and_then(|presenter| presenter.latest(id)),
                self.views.get(&id).and_then(|view| view.presented.as_ref()),
            ) {
                (Some(previous), Some(shown)) => {
                    same_frame(previous, shown, &commit, |url| self.lctx.image_manager.is_cached(url))
                }
                _ => false,
            };
        // The frame log (SCROLL-LAG): a frame to draw carries what the page thread spent since its
        // last one. A frame's document is drawn by its parent's frame, whose commit takes the work.
        // The log's flag first: with it off nothing else is read (R2 on #1857).
        if let Some((chrome, url)) = log {
            if moved && !identical && !self.is_frame_view(id) {
                commit.page_work = frame_log::take_page_work(id.raw(), chrome, url.as_ref());
            }
        }
        if identical {
            // The inputs this commit took moved no frame (LAT1c).
            let n = (std::mem::take(&mut commit.inputs).len() as u32)
                .saturating_add(std::mem::take(&mut commit.inputs_unpresented));
            let generation = commit.generation;
            self.presenter.as_mut().unwrap().commit(id, commit);
            if let Some(view) = self.views.get_mut(&id) {
                view.inputs_unpresented = view.inputs_unpresented.saturating_add(n);
                if let Some(shown) = view.presented.as_mut() {
                    shown.generation = generation;
                }
                view.frames_unchanged += 1;
            }
            return Ok(());
        }
        if !moved {
            // A draw for any other reason presents the commit already held.
            // The inputs this commit took moved no frame (LAT1c).
            let n = (commit.inputs.len() as u32).saturating_add(commit.inputs_unpresented);
            if let Some(view) = self.views.get_mut(&id) {
                view.inputs_unpresented = view.inputs_unpresented.saturating_add(n);
            }
        } else if self.presenter.is_none() {
            // Compare command buffers on the page thread. The window can
            // then recognize equivalent paint by identity, even if it missed
            // intermediate commits. Keep the view's own list for node slots.
            if let Some(previous) = self.page_commits.get(&id) {
                commit.share_equal_paint(previous);
            }
            // The window thread presents. This thread only publishes.
            // The event is how a load still in progress hands the frame
            // over: the load future holds this engine, and the poll loop
            // can read the channel while that future is pending.
            if commit.list.is_some() {
                let _ = self.event_tx.send(EngineEvent::FrameCommitted(commit.clone()));
            } else {
                // Not laid out, so never drawn: its inputs go to the next
                // commit as `no_frame` (LAT1c).
                let n = (commit.inputs.len() as u32).saturating_add(commit.inputs_unpresented);
                if let Some(view) = self.views.get_mut(&id) {
                    view.inputs_unpresented = view.inputs_unpresented.saturating_add(n);
                }
            }
            self.page_commits.insert(id, commit);
            return Ok(());
        } else {
            self.presenter.as_mut().unwrap().commit(id, commit);
        }
        if self.presenter.is_none() {
            return Ok(());
        }
        // A frame's document is an offscreen view with no surface or texture of its own: its
        // parent's frame draws it. Until FRAME-STAGES its present failed ("Surface not found"),
        // which ended every relayout of a frame's document in an error after the work was done:
        // no relayout line, no stats.
        if self.is_frame_view(id) {
            return Ok(());
        }

        // The presenter's: upload, execute, present.
        let presented = self.presenter.as_mut().unwrap().present(
            id,
            viewhost_id,
            is_headless,
            &self.lctx.image_manager,
        )?;

        if let (Some(presented), Some(view)) = (presented, self.views.get_mut(&id)) {
            view.presented = Some(presented);
            view.inspector.painted();
            view.frames_presented += 1;
        }
        Ok(())
    }

    /// Drain IPC messages from all views.
    ///
    /// Returns a Vec of (EngineViewId, IpcMessage) tuples for messages received
    /// via `window.ipc.postMessage()` from JavaScript in any view.
    ///
    /// This should be called periodically (e.g., during the message loop) to
    /// process IPC messages from the Chrome UI, Shelf, and Content views.
    pub fn drain_ipc_messages(&self) -> Vec<(EngineViewId, IpcMessage)> {
        let mut messages = Vec::new();

        for (&view_id, view_state) in &self.views {
            if let Some(ref bindings) = view_state.bindings {
                let drained = bindings.drain_ipc_queue();
                if !view_state.app_owned {
                    log_ignored_ipc(view_id, &drained);
                    continue;
                }
                for ipc_msg in drained {
                    messages.push((view_id, ipc_msg));
                }
            }
        }

        messages
    }

    /// What `id`'s page posted with `window.ipc.postMessage` since the
    /// last drain.
    pub fn drain_view_ipc(&self, id: EngineViewId) -> Vec<IpcMessage> {
        let Some(view) = self.views.get(&id) else {
            return Vec::new();
        };
        let drained = view
            .bindings
            .as_ref()
            .map(|bindings| bindings.drain_ipc_queue())
            .unwrap_or_default();
        if !view.app_owned {
            log_ignored_ipc(id, &drained);
            return Vec::new();
        }
        drained
    }

    /// What the internal page in view `id` ([`Self::load_internal_page_as`])
    /// posted since the last drain, with the navigation id of that
    /// document. Empty for any other document.
    pub fn drain_view_internal_reads(&self, id: EngineViewId) -> (u64, Vec<String>) {
        let Some(view) = self.views.get(&id) else {
            return (0, Vec::new());
        };
        let reads = view
            .bindings
            .as_ref()
            .filter(|bindings| bindings.is_internal_page())
            .map(|bindings| bindings.drain_internal_reads())
            .unwrap_or_default();
        (view.nav_id, reads)
    }

    /// Hand `response_json` (a JSON value) to the internal page that asked,
    /// as a `hiwave-response` event at its window. Only while view `id`
    /// still shows that document: navigation `nav_id`, built as an internal
    /// page. Returns whether it was delivered.
    pub fn answer_view_internal_read(
        &mut self,
        id: EngineViewId,
        nav_id: u64,
        response_json: &str,
    ) -> bool {
        let same_document = self.views.get(&id).is_some_and(|view| {
            view.nav_id == nav_id
                && view.live_bindings().is_some_and(|bindings| bindings.is_internal_page())
        });
        if !same_document {
            return false;
        }
        // The answer is data: parsed from a string literal, never spliced in
        // as script.
        let literal = serde_json::to_string(response_json).unwrap_or_else(|_| "\"null\"".to_string());
        let script = format!(
            "window.dispatchEvent(new CustomEvent('hiwave-response', {{ detail: JSON.parse({literal}) }})); 0"
        );
        self.execute_script(id, &script).is_ok()
    }

    /// Check if any view has pending IPC messages.
    pub fn has_pending_ipc(&self) -> bool {
        self.views.values().any(|v| {
            v.bindings
                .as_ref()
                .map(|b| b.has_pending_ipc())
                .unwrap_or(false)
        })
    }
}

/// CH3.A7: IPC from a view the app does not own is dropped. The log names
/// each message's `cmd` (when it is a plain identifier) and its size,
/// never the body: a page's text must not reach the log.
pub(crate) fn log_ignored_ipc(view: EngineViewId, messages: &[IpcMessage]) {
    for message in messages {
        warn!(
            ?view,
            cmd = %ipc_cmd_shape(&message.payload),
            bytes = message.payload.len(),
            "IPC from a view the app does not own ignored"
        );
    }
}

/// The `cmd` of an IPC body when it is a short `[a-z0-9_]` name, else a
/// placeholder; nothing else of the body.
pub(crate) fn ipc_cmd_shape(payload: &str) -> String {
    let cmd = serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .and_then(|v| v.get("cmd").and_then(|c| c.as_str()).map(str::to_owned));
    match cmd {
        Some(c)
            if !c.is_empty()
                && c.len() <= 48
                && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') =>
        {
            c
        }
        Some(_) => "<non-identifier>".to_string(),
        None => "<no cmd>".to_string(),
    }
}
