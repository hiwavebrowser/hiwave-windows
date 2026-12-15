//! The presentation half of the engine: the view host, the compositor
//! (surfaces and headless textures) and the renderer.
//!
//! Threads plan M3, first PR (the pure move). Before this module the
//! `Engine` held `viewhost`, `compositor` and `renderer` beside the page
//! state (documents, bindings, layout, display lists), and `render`
//! reached into both. Now everything that touches a window, a GPU surface
//! or the renderer lives here, and the page side hands it what to draw:
//! a display list, a scroll offset and a frame generation. The engine
//! still calls it on the same thread, in the same order, with the same
//! arguments as before; nothing about a frame changes. The second PR
//! makes the hand-over a `FrameCommit` and gives the presenter its own
//! latest-commit-per-view store, which is what a page thread (M4) needs.
//!
//! Bodies are moved from `lib.rs` as they were, so the diff of the first
//! PR is read as a move. Where a body read a `ViewState` field, the field
//! is now an argument.
//!
//! Second PR: the hand-over is a [`FrameCommit`], an immutable record the
//! page side builds when its frame changes (a new display list, a new
//! scroll offset) and the presenter keeps as the newest commit per view
//! (`THREAD_OWNERSHIP_2026-10.md` §3 option A, "How a frame gets to the
//! screen"; threads plan invariant 4). `present` draws a view's latest
//! commit and nothing else: it never reads the page's `ViewState`, so at
//! M4 the commit can arrive over a channel from a page thread and the
//! window thread keeps drawing the last frame it was given while the
//! page is busy. Everything a commit holds is `Send + Sync`
//! (`send_bounds_tests`). The W-gate log (`wgate.rs`) times the
//! presenter's own stages and reports input-to-present latency here.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rustkit_compositor::Compositor;
use rustkit_image::ImageManager;
use rustkit_layout::DisplayList;
use rustkit_renderer::{RenderStats, Renderer};
use rustkit_viewhost::{Bounds, ViewHost, ViewHostTrait, ViewId};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use rustkit_viewhost::WindowHandle;
use tracing::{debug, info, trace, warn};
use url::Url;

#[cfg(windows)]
use windows::Win32::Foundation::HWND;

use super::wgate::{self, HoldStage, InputLatency, InputMark, VisitTag};
use super::{EngineError, EngineViewId, PresentedFrame};

/// One frame, as the page side hands it over: everything the presenter
/// needs to draw it, and nothing the page side can change afterwards.
/// The display list is shared by `Arc` (the page keeps its own handle for
/// exports and hit tests); a commit holds it alive after the page has
/// moved on, so the window can keep drawing the last frame of a page
/// that is mid-relayout or replaced (invariant 11 in part: images, glyph
/// runs and SVGs are the R1 audit's).
#[derive(Debug, Clone)]
pub struct FrameCommit {
    /// `ViewState::frame_generation` of `list`: counts the display lists
    /// the view has been given.
    pub generation: u64,
    /// `ViewState::nav_id` (M3b) of the document `list` was built from: a
    /// commit from a navigation the page has since left is still drawable,
    /// and still named.
    pub nav_generation: u64,
    /// `None` before the view's first layout: the background is drawn.
    pub list: Option<Arc<DisplayList>>,
    /// Root scrollbar commands, drawn after the shared page in the same pass.
    pub root_scrollbar: Option<Arc<[rustkit_layout::DisplayCommand]>>,
    /// Routing and acknowledgements for window-thread trackpad scrolling.
    pub wheel: crate::WheelFrame,
    /// The scroll offset the frame is drawn at, in CSS pixels.
    pub scroll_offset: (f32, f32),
    /// The largest offset the page allows (`ViewState::max_scroll_offset`),
    /// so a presenter-side scroll (M4b) can clamp without asking the page.
    pub max_scroll_offset: (f32, f32),
    /// The viewport the list was laid out for, in CSS pixels (0 x 0 before
    /// the first layout).
    pub laid_out_for: (u32, u32),
    /// Every input the page took since its last commit (moves sampled:
    /// the earliest one), for the input-to-present log (LAT1c). The
    /// presenter measures each once, when it presents this frame.
    pub inputs: Vec<InputMark>,
    /// Inputs since the last commit whose turn changed no frame, or that
    /// a navigation overtook (`no_frame` on the input-to-present line).
    pub inputs_unpresented: u32,
    /// The view and host this frame belongs to (LAT1c).
    pub visit: VisitTag,
    /// The page's canvas colour (CSS 2.1 §14.2), as the window should
    /// clear a surface that is larger than `laid_out_for`. Opaque; a
    /// transparent canvas is white.
    pub canvas: [f64; 4],
    /// A `<select>` drop-down is open in this frame (CH2.E6b). Like the
    /// platform popup it stands for, it takes every press while open: a
    /// press outside it closes it and goes nowhere else, so a view with a
    /// region (the RustKit chrome over the page) is hit everywhere.
    pub modal_popup: bool,
    /// The `@font-face` set `list` was built with (E56). The window draws
    /// a content thread's frame on its own thread, whose slot holds other
    /// faces or none; it installs these before drawing, because a line
    /// drawn per character resolves its family by name when drawn.
    pub web_fonts: rustkit_layout::webfonts::FaceSet,
    /// The frame log's page side of this frame (`HIWAVE_FRAME_LOG=1`, SCROLL-LAG): what the page
    /// thread spent on it, by phase, and the input it answers. `None` with the log off.
    pub page_work: Option<Arc<crate::frame_log::PageWork>>,
}

impl FrameCommit {
    /// Only the drawing commands cross to the renderer. Equal commands
    /// can share a buffer without merging input, wheel regions or geometry.
    /// A pure scroll never compares the contents of two lists.
    pub(crate) fn share_equal_paint(&mut self, previous: &Self) {
        if self.nav_generation != previous.nav_generation || self.scroll_offset != previous.scroll_offset {
            return;
        }
        if let (Some(old), Some(new)) = (&previous.list, &mut self.list) {
            if !Arc::ptr_eq(old, new) && !old.commands.is_panel_edit()
                && !new.commands.is_panel_edit() && old.commands == new.commands {
                *new = Arc::clone(old);
            }
        }
    }

    /// Take the inputs this commit carries (LAT1c), leaving none: the
    /// window calls it once the commit has been handed to its presenter,
    /// so a redraw of the same commit (a resize) does not measure them
    /// again.
    pub fn take_inputs(&mut self) -> (Vec<InputMark>, u32) {
        (std::mem::take(&mut self.inputs), std::mem::take(&mut self.inputs_unpresented))
    }

    /// The window has handed this commit to its presenter (drawn, or its inputs counted
    /// `no_frame`): it hands nothing on to the commit that replaces it. Its inputs are measured
    /// and its page work is in the drawn frame's line, so neither rides the next commit
    /// ([`Self::absorb_undrawn`]). Call it after each present.
    pub fn presented(&mut self) {
        self.take_inputs();
        self.page_work = None;
    }

    /// `older` is being replaced by this commit before the window drew it
    /// (LAT1c): its inputs ride this one, ahead of this one's own, so an
    /// input made while the window was slow is measured by the frame that
    /// finally shows it rather than lost with the frame it skipped. Inputs
    /// of another visit are counted `no_frame` instead.
    pub fn absorb_undrawn(&mut self, older: &mut FrameCommit) {
        // The frame log: the skipped frame's page work is this frame's too.
        if let Some(skipped) = older.page_work.take() {
            match self.page_work.as_mut() {
                Some(work) => Arc::make_mut(work).absorb(&skipped),
                None => self.page_work = Some(skipped),
            }
        }
        let (mut inputs, unpresented) = older.take_inputs();
        if inputs.is_empty() && unpresented == 0 {
            return;
        }
        if older.visit != self.visit {
            self.inputs_unpresented = self
                .inputs_unpresented
                .saturating_add(unpresented)
                .saturating_add(inputs.len() as u32);
            return;
        }
        self.inputs_unpresented = self.inputs_unpresented.saturating_add(unpresented);
        inputs.append(&mut self.inputs);
        self.inputs = inputs;
    }
}

/// The window thread's half of the engine: every NSView/HWND, every GPU
/// surface and the one renderer. See the module doc.
pub(crate) struct Presenter {
    viewhost: ViewHost,
    compositor: Compositor,
    renderer: Option<Renderer>,
    /// The newest commit of each view: what `present` draws.
    commits: HashMap<EngineViewId, FrameCommit>,
    image_commands: ImageCommands,
    /// Input-to-present samples (W-gate).
    latency: InputLatency,
    /// The frame log (SCROLL-LAG): each view's last presented frame, when it was drawn and which
    /// commit it was (navigation, generation, scroll offset), for the interval and the `new` mark.
    frame_log_last: HashMap<EngineViewId, (std::time::Instant, (u64, u64, (f32, f32)))>,
    /// Views whose most recent render attempt failed. A view entering this
    /// set logs one `warn!`; leaving it logs recovery. Without this, a
    /// persistently failing render (e.g. a wedged surface) freezes the
    /// screen while the log stays silent.
    render_failing: HashSet<EngineViewId>,
    /// `EngineConfig::background_color`: what a view shows before its
    /// first frame.
    background_color: [f64; 4],
    /// Host views drawn as transparent surfaces (CH3.A3c).
    transparent: HashSet<ViewId>,
    /// Images handed to the renderer so far (tests: one upload per image,
    /// however often the frame is drawn).
    #[cfg(test)]
    pub(crate) images_uploaded: usize,
}

/// Image discovery depends on the display list, but texture readiness,
/// video frames and canvas uploads can change between draws of that list.
/// Keep only indices, in first-use order, without copying data URLs.
#[derive(Default)]
struct ImageCommands {
    list: std::sync::Weak<DisplayList>,
    indices: Vec<usize>,
}

impl ImageCommands {
    fn sources<'a>(&'a mut self, list: &'a Arc<DisplayList>) -> impl Iterator<Item = (&'a String, bool)> {
        use rustkit_layout::DisplayCommand as Cmd;
        fn source(cmd: &Cmd) -> Option<(&String, bool)> {
            match cmd {
                Cmd::BackgroundImage { url, .. } | Cmd::Image { url, .. } => Some((url, false)),
                Cmd::MaskedColor { url, .. } => Some((url, true)),
                _ => None,
            }
        }
        if self.list.as_ptr() != Arc::as_ptr(list) {
            self.list = Arc::downgrade(list);
            self.indices.clear();
            let mut seen = HashSet::new();
            for (i, cmd) in list.commands.iter().enumerate() {
                if source(cmd).is_some_and(|key| seen.insert(key)) {
                    self.indices.push(i);
                }
            }
        }
        self.indices.iter().filter_map(|&i| source(&list.commands[i]))
    }
}

impl Presenter {
    /// The view host, the compositor and the renderer, as `Engine::new`
    /// built them.
    pub(crate) fn new(background_color: [f64; 4]) -> Result<Self, EngineError> {
        // Initialize ViewHost
        let viewhost = ViewHost::new();

        // Initialize Compositor (unit tests serialise device creation; see
        // `test_compositor`)
        #[cfg(test)]
        let compositor = super::test_compositor();
        #[cfg(not(test))]
        let compositor = Compositor::new();
        let compositor = compositor.map_err(|e| EngineError::RenderError(e.to_string()))?;

        // Initialize Renderer
        let renderer = Renderer::new(
            compositor.device_arc(),
            compositor.queue_arc(),
            compositor.surface_format(),
        )
        .map_err(|e| EngineError::RenderError(e.to_string()))?;

        info!(
            adapter = ?compositor.adapter_info().name,
            "Engine initialized with GPU renderer"
        );

        Ok(Self {
            viewhost,
            compositor,
            renderer: Some(renderer),
            commits: HashMap::new(),
            image_commands: ImageCommands::default(),
            latency: InputLatency::default(),
            frame_log_last: HashMap::new(),
            render_failing: HashSet::new(),
            background_color,
            transparent: HashSet::new(),
            #[cfg(test)]
            images_uploaded: 0,
        })
    }

    /// A presenter with a compositor and no renderer: what the layout-only
    /// test engines built by hand (`renderer: None`).
    #[cfg(test)]
    pub(crate) fn layout_only(compositor: Compositor) -> Self {
        Self {
            viewhost: ViewHost::new(),
            compositor,
            renderer: None,
            commits: HashMap::new(),
            image_commands: ImageCommands::default(),
            latency: InputLatency::default(),
            frame_log_last: HashMap::new(),
            render_failing: HashSet::new(),
            background_color: super::EngineConfig::default().background_color,
            transparent: HashSet::new(),
            images_uploaded: 0,
        }
    }

    // ----- commits -------------------------------------------------------

    /// Take `commit` as the newest frame of view `id`; the one before it
    /// is dropped (with the last `Arc` to its list, when the page side has
    /// moved on too).
    pub(crate) fn commit(&mut self, id: EngineViewId, commit: FrameCommit) {
        self.commits.insert(id, commit);
    }

    /// The newest commit of view `id`, if it has had one.
    pub(crate) fn latest(&self, id: EngineViewId) -> Option<&FrameCommit> {
        self.commits.get(&id)
    }

    /// Input-to-present samples recorded so far (tests).
    #[cfg(test)]
    pub(crate) fn latency_samples(&self) -> u64 {
        self.latency.samples
    }

    /// The input-to-present samples and lines so far (tests).
    #[cfg(test)]
    pub(crate) fn latency(&mut self) -> &mut InputLatency {
        &mut self.latency
    }

    /// `commit` was just presented for view `id`: one sample per input it
    /// carries, and its `no_frame` count, under its visit. Once: a commit
    /// drawn again (a new surface size, the one-second refresh) is not
    /// those inputs' frame a second time.
    fn measure_inputs(&mut self, id: EngineViewId, commit: &FrameCommit) {
        if commit.inputs.is_empty() && commit.inputs_unpresented == 0 {
            return;
        }
        let now = std::time::Instant::now();
        // The `no_frame` count first: a navigation's first commit carries
        // the inputs the document being left took and never drew, which
        // are the line of the visit before.
        self.latency.unpresented(u64::from(commit.inputs_unpresented));
        self.latency.begin(&commit.visit);
        for input in &commit.inputs {
            let ms = now.saturating_duration_since(input.at).as_secs_f64() * 1000.0;
            debug!(ms, seq = input.seq, kind = input.kind.name(), "Input to present");
            self.latency.record(input.kind, ms);
        }
        if let Some(stored) = self.commits.get_mut(&id) {
            stored.inputs.clear();
            stored.inputs_unpresented = 0;
        }
    }

    /// `commit`'s inputs were not presented by this presenter (its frame
    /// was already on screen, not laid out, or failed to draw): they are
    /// `no_frame` for its visit.
    pub(crate) fn note_unpresented(&mut self, commit: &FrameCommit) {
        let n = commit.inputs.len() as u64 + u64::from(commit.inputs_unpresented);
        if n == 0 {
            return;
        }
        self.latency.begin(&commit.visit);
        self.latency.unpresented(n);
    }

    // ----- views and surfaces -------------------------------------------

    /// A host view (NSView / HWND child) in `parent`.
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub(crate) fn create_host_view(
        &self,
        parent: WindowHandle,
        bounds: Bounds,
    ) -> Result<ViewId, EngineError> {
        <ViewHost as ViewHostTrait>::create_view(&self.viewhost, parent, bounds)
            .map_err(|e| EngineError::ViewError(e.to_string()))
    }

    /// The GPU surface of a host view.
    #[cfg(target_os = "windows")]
    pub(crate) fn attach_surface(&mut self, viewhost_id: ViewId, bounds: Bounds) -> Result<(), EngineError> {
        // Create compositor surface
        let hwnd = <ViewHost as ViewHostTrait>::get_hwnd(&self.viewhost, viewhost_id)
            .map_err(|e| EngineError::ViewError(e.to_string()))?;

        unsafe {
            self.compositor
                .create_surface_for_hwnd(viewhost_id, hwnd, bounds.width, bounds.height)
                .map_err(|e| EngineError::RenderError(e.to_string()))?;
        }
        Ok(())
    }

    /// The GPU surface of a host view.
    #[cfg(target_os = "macos")]
    pub(crate) fn attach_surface(&mut self, viewhost_id: ViewId, bounds: Bounds) -> Result<(), EngineError> {
        // Get raw window handle for compositor
        let raw_handle =
            <ViewHost as ViewHostTrait>::get_raw_window_handle(&self.viewhost, viewhost_id)
                .map_err(|e| EngineError::ViewError(e.to_string()))?;

        // Create compositor surface
        unsafe {
            self.compositor
                .create_surface_for_raw_handle(viewhost_id, raw_handle, bounds.width, bounds.height)
                .map_err(|e| EngineError::RenderError(e.to_string()))?;
        }
        Ok(())
    }

    /// A headless texture in place of a surface.
    #[cfg(any(test, feature = "headless"))]
    pub(crate) fn create_headless_texture(&mut self, viewhost_id: ViewId, bounds: Bounds) -> Result<(), EngineError> {
        self.compositor
            .create_headless_texture(viewhost_id, bounds.width, bounds.height)
            .map_err(|e| EngineError::RenderError(e.to_string()))
    }

    /// The background colour, before the view's first frame.
    pub(crate) fn clear_to_background(&self, viewhost_id: ViewId) -> Result<(), EngineError> {
        self.compositor
            .render_solid_color(viewhost_id, self.background_color)
            .map_err(|e| EngineError::RenderError(e.to_string()))
    }

    /// Whether `viewhost_id` is drawn as a transparent surface (CH3.A3c,
    /// the RustKit chrome over the page): its frame is cleared to
    /// (0, 0, 0, 0) instead of its canvas, so what it does not paint shows
    /// the views below; the surface is premultiplied and not opaque.
    pub(crate) fn set_transparent(&mut self, viewhost_id: ViewId, transparent: bool) {
        if transparent {
            self.transparent.insert(viewhost_id);
        } else {
            self.transparent.remove(&viewhost_id);
        }
        match self.compositor.set_surface_transparent(viewhost_id, transparent) {
            Ok(_) => {}
            Err(error) => warn!(%error, "surface alpha mode not changed"),
        }
    }

    /// The colour a view shows before its first frame: its background, or
    /// nothing for a transparent view.
    pub(crate) fn clear_to_empty(&self, viewhost_id: ViewId) -> Result<(), EngineError> {
        let colour = if self.transparent.contains(&viewhost_id) { [0.0; 4] } else { self.background_color };
        self.compositor
            .render_solid_color(viewhost_id, colour)
            .map_err(|e| EngineError::RenderError(e.to_string()))
    }

    /// A headless view's texture as RGBA, alpha kept (tests).
    #[cfg(test)]
    pub(crate) fn read_headless_rgba(&self, viewhost_id: ViewId) -> Result<(u32, u32, Vec<u8>), EngineError> {
        self.compositor
            .read_headless_rgba(viewhost_id)
            .map_err(|e| EngineError::RenderError(e.to_string()))
    }

    /// Drop a view's surface and host view, and forget its render state.
    pub(crate) fn destroy_view(&mut self, id: EngineViewId, viewhost_id: ViewId) {
        self.render_failing.remove(&id);
        self.commits.remove(&id);

        // Destroy compositor surface
        let _ = self.compositor.destroy_surface(viewhost_id);

        // Destroy viewhost view
        let _ = <ViewHost as ViewHostTrait>::destroy_view(&self.viewhost, viewhost_id);
    }

    /// The surface half of a resize: the viewhost's bounds and the GPU
    /// surface (or the headless texture) take the new size.
    pub(crate) fn apply_bounds(
        &mut self,
        viewhost_id: ViewId,
        is_headless: bool,
        bounds: Bounds,
    ) -> Result<(), EngineError> {
        if is_headless {
            // Headless view: recreate headless texture with new size
            // First destroy old texture
            self.compositor.destroy_headless_texture(viewhost_id).ok(); // Ignore errors if it doesn't exist

            // Create new texture with new size
            self.compositor
                .create_headless_texture(viewhost_id, bounds.width, bounds.height)
                .map_err(|e| EngineError::RenderError(e.to_string()))?;
        } else {
            // Regular view: resize viewhost and surface
            self.viewhost
                .set_bounds(viewhost_id, bounds)
                .map_err(|e| EngineError::ViewError(e.to_string()))?;

            self.compositor
                .resize_surface(viewhost_id, bounds.width, bounds.height)
                .map_err(|e| EngineError::RenderError(e.to_string()))?;
        }
        Ok(())
    }

    /// The host view's bounds (a headless view has none here; the page
    /// side keeps those).
    /// The platform view pointer (`NSView` on macOS). 0 when the view is gone.
    pub(crate) fn raw_view(&self, viewhost_id: ViewId) -> isize {
        self.viewhost.raw_view(viewhost_id)
    }

    pub(crate) fn host_bounds(&self, viewhost_id: ViewId) -> Result<Bounds, EngineError> {
        self.viewhost
            .get_bounds(viewhost_id)
            .map_err(|e| EngineError::ViewError(e.to_string()))
    }

    /// The surface's (or headless texture's) size in device pixels.
    pub(crate) fn surface_size(&self, viewhost_id: ViewId) -> Result<(u32, u32), EngineError> {
        self.compositor
            .get_surface_size(viewhost_id)
            .map_err(|e| EngineError::RenderError(e.to_string()))
    }

    /// Give the host view keyboard focus (the window system's half of
    /// focus; see `Engine::grab_keyboard`).
    pub(crate) fn grab_keyboard(&self, viewhost_id: ViewId) {
        let _ = <ViewHost as ViewHostTrait>::focus_view(&self.viewhost, viewhost_id);
    }

    pub(crate) fn focus(&self, viewhost_id: ViewId) -> Result<(), EngineError> {
        self.viewhost
            .focus(viewhost_id)
            .map_err(|e| EngineError::ViewError(e.to_string()))
    }

    pub(crate) fn set_visible(&self, viewhost_id: ViewId, visible: bool) -> Result<(), EngineError> {
        self.viewhost
            .set_visible(viewhost_id, visible)
            .map_err(|e| EngineError::ViewError(e.to_string()))
    }

    /// Get the native window handle (HWND) for a view.
    #[cfg(windows)]
    pub(crate) fn hwnd(&self, viewhost_id: ViewId) -> Result<HWND, EngineError> {
        self.viewhost
            .get_hwnd(viewhost_id)
            .map_err(|e| EngineError::ViewError(e.to_string()))
    }

    /// Get GPU info.
    pub(crate) fn gpu_info(&self) -> String {
        format!("{:?}", self.compositor.adapter_info())
    }

    /// Batch sizes and stack depths of the last frame (shell diagnostics /
    /// screenshot harness).
    pub(crate) fn render_stats(&self) -> RenderStats {
        self.renderer
            .as_ref()
            .map(|r| r.get_render_stats())
            .unwrap_or_default()
    }

    // ----- drawing -------------------------------------------------------

    /// Bookkeeping around one `present`: warn once per failure episode,
    /// not per frame (a wedged surface renders at event rate and would
    /// flood the log, but total silence is how a frozen screen goes
    /// undiagnosed for a whole session), and log the recovery.
    pub(crate) fn note_render_result(&mut self, id: EngineViewId, result: &Result<(), EngineError>) {
        match result {
            Ok(()) => {
                if self.render_failing.remove(&id) {
                    info!(?id, "View render recovered");
                }
            }
            Err(e) => {
                if self.render_failing.insert(id) {
                    warn!(?id, error = %e, "View render failing; frames are NOT being presented (will log again on recovery)");
                } else {
                    trace!(?id, error = %e, "View render still failing");
                }
            }
        }
    }

    /// Draw view `id`'s newest commit: upload the images its display list
    /// names, execute the list (scrolled, for a window view) and present.
    /// Returns what the frame was drawn from, for `Engine::frame_is_current`;
    /// `None` only from the no-renderer fallback of a window view, which
    /// drew the background and recorded nothing before this module existed
    /// (there is always a renderer, so that arm is dead; kept as it was).
    /// A view with no commit yet draws its background.
    ///
    /// `viewhost_id` and `is_headless` are the view's surface, which the
    /// presenter owns; nothing of the page's state is read here.
    ///
    /// Was the body of `Engine::render` after its view reads.
    pub(crate) fn present(
        &mut self,
        id: EngineViewId,
        viewhost_id: ViewId,
        is_headless: bool,
        images: &ImageManager,
    ) -> Result<Option<PresentedFrame>, EngineError> {
        let Some(start) = crate::frame_log::present_start() else {
            return self.present_frame(id, viewhost_id, is_headless, images);
        };
        // The frame log (SCROLL-LAG): the commit as it was before the draw (its inputs are
        // measured and cleared by it).
        let commit = self.commits.get(&id).map(|c| {
            let oldest_input = c.inputs.iter().map(|i| i.at).min();
            ((c.nav_generation, c.generation, c.scroll_offset), c.page_work.clone(), oldest_input)
        });
        let drawn = self.present_frame(id, viewhost_id, is_headless, images)?;
        if drawn.is_some() {
            let stats = self.renderer.as_ref().map(|r| r.last_frame_stats()).unwrap_or_default();
            let present = crate::frame_log::present_done(start, stats);
            let now = std::time::Instant::now();
            let (frame, page, oldest_input) = commit.unwrap_or(((0, 0, (0.0, 0.0)), None, None));
            let (nav, generation, _) = frame;
            // A frame is new when its commit or its scroll offset is (a scroll draws the same
            // display list at a new offset).
            let last = self.frame_log_last.insert(id, (now, frame));
            let interval_ms = last.map_or(0.0, |(at, _)| now.saturating_duration_since(at).as_secs_f64() * 1000.0);
            let new = last.map_or(true, |(_, shown)| shown != frame);
            // The page work goes with the first draw of its commit only.
            let page = if new { page } else { None };
            if new {
                if let Some(stored) = self.commits.get_mut(&id) {
                    stored.page_work = None;
                }
            }
            // From the oldest input's native time to the end of this present.
            let input_to_present_ms = oldest_input.map(|at| now.saturating_duration_since(at).as_secs_f64() * 1000.0);
            crate::frame_log::log_frame(
                interval_ms,
                id.raw(),
                nav,
                generation,
                new,
                page.as_deref(),
                &present,
                input_to_present_ms,
            );
        }
        Ok(drawn)
    }

    /// [`Self::present`]'s draw (the frame log aside).
    fn present_frame(
        &mut self,
        id: EngineViewId,
        viewhost_id: ViewId,
        is_headless: bool,
        images: &ImageManager,
    ) -> Result<Option<PresentedFrame>, EngineError> {
        // The commit is the presenter's own; it is cloned out (an `Arc`
        // and a few words) so the draw can borrow the renderer mutably.
        let commit = self.commits.get(&id).cloned().unwrap_or(FrameCommit {
            generation: 0,
            nav_generation: 0,
            list: None,
            root_scrollbar: None,
            wheel: Default::default(),
            scroll_offset: (0.0, 0.0),
            max_scroll_offset: (0.0, 0.0),
            laid_out_for: (0, 0),
            inputs: Vec::new(),
            inputs_unpresented: 0,
            visit: VisitTag::none(),
            canvas: self.background_color,
            modal_popup: false,
            web_fonts: Default::default(),
            page_work: None,
        });
        // The faces the frame was built with, on the thread that draws it
        // (E56): this thread's slot may hold another document's, or none.
        rustkit_layout::webfonts::install_set(&commit.web_fonts);
        // A transparent view clears to nothing: what its document does not
        // paint shows the views below (CH3.A3c).
        let transparent = self.transparent.contains(&viewhost_id);
        let canvas = if transparent { [0.0; 4] } else { commit.canvas };
        let display_list = commit.list.as_ref();
        let generation = commit.generation;
        let scroll_offset = commit.scroll_offset;
        let overlay = commit.root_scrollbar.as_deref().unwrap_or_default();
        let cmd_count = display_list.map(|dl| dl.commands.len()).unwrap_or(0) + overlay.len();

        trace!(
            ?id,
            has_display_list = display_list.is_some(),
            cmd_count,
            is_headless,
            "Rendering view"
        );

        // Get surface size and update renderer viewport before rendering
        let (surface_width, surface_height) = {
            let _surface_span = tracing::debug_span!("get_surface_size").entered();
            self.compositor
                .get_surface_size(viewhost_id)
                .map_err(|e| EngineError::RenderError(e.to_string()))?
        };

        if let Some(renderer) = &mut self.renderer {
            renderer.set_viewport_size(surface_width, surface_height);
        }

        // What this frame is drawn from, kept when it has been presented.
        let mut missing_images = Vec::new();
        let upload_time = wgate::time_stage(HoldStage::Execute);

        // Upload images from cache to renderer before drawing
        if let Some(display_list) = display_list {
            missing_images = self.upload_display_list_images(images, display_list);
        }
        let presented = PresentedFrame {
            generation,
            scroll_offset,
            surface: (surface_width, surface_height),
            missing_images,
            at: std::time::Instant::now(),
        };
        drop(upload_time);

        // Render based on whether view is headless or not
        if is_headless {
            // Headless rendering path - no surface, no present
            let texture_view = {
                let _texture_span = tracing::debug_span!("get_headless_texture_view").entered();
                self.compositor
                    .get_headless_texture_view(viewhost_id)
                    .map_err(|e| EngineError::RenderError(e.to_string()))?
            };
            let _execute_time = wgate::time_stage(HoldStage::Execute);

            let _execute_span = tracing::info_span!("renderer_execute", cmd_count).entered();
            if let Some(renderer) = &mut self.renderer {
                // A headless view is drawn unscrolled, as it always was.
                Self::execute(renderer, display_list, overlay, (0.0, 0.0), &texture_view, canvas, transparent)?;
            } else {
                // Fallback to compositor solid color
                self.compositor
                    .render_solid_color(viewhost_id, self.background_color)
                    .map_err(|e| EngineError::RenderError(e.to_string()))?;
            }

            // No present() needed for headless - texture is already updated
        } else {
            // Regular surface rendering path
            let acquire_time = wgate::time_stage(HoldStage::Acquire);
            let (output, texture_view) = {
                let _texture_span = tracing::debug_span!("get_surface_texture").entered();
                self.compositor
                    .get_surface_texture(viewhost_id)
                    .map_err(|e| EngineError::RenderError(e.to_string()))?
            };
            drop(acquire_time);

            // Scroll is applied at render time as a whole-page translate:
            // the display list stays in document coordinates and the
            // renderer shifts it by the clamped offset scroll_view()
            // maintains (`Renderer::set_scroll_offset`), so a scrolled
            // frame draws the page's own list, not a copy of it.

            // Render using display list if available, otherwise just clear to background
            let execute_time = wgate::time_stage(HoldStage::Execute);
            {
                let _execute_span = tracing::info_span!("renderer_execute", cmd_count).entered();
                if let Some(renderer) = &mut self.renderer {
                    Self::execute(renderer, display_list, overlay, scroll_offset, &texture_view, canvas, transparent)?;
                } else {
                    // Fallback to compositor solid color (shouldn't normally happen)
                    drop(output); // Release the texture
                    self.compositor
                        .render_solid_color(viewhost_id, self.background_color)
                        .map_err(|e| EngineError::RenderError(e.to_string()))?;
                    return Ok(None);
                }
            }

            drop(execute_time);

            // Present surface texture
            let _present_time = wgate::time_stage(HoldStage::Present);
            self.compositor.present(output);
        }

        // The W-gate's second figure (LAT1c): from each input's native
        // event time to this present. A headless view presents nothing,
        // but its draw is the same work, so it is measured the same way.
        self.measure_inputs(id, &commit);

        Ok(Some(presented))
    }

    /// Execute `display_list` (or nothing, which clears to the background)
    /// at `scroll_offset` into `target`: the one draw both kinds of view
    /// share. The list is borrowed, never copied.
    fn execute(
        renderer: &mut Renderer,
        display_list: Option<&Arc<DisplayList>>,
        overlay: &[rustkit_layout::DisplayCommand],
        scroll_offset: (f32, f32),
        target: &wgpu::TextureView,
        canvas: [f64; 4],
        transparent: bool,
    ) -> Result<(), EngineError> {
        renderer.set_scroll_offset(scroll_offset);
        renderer.set_clear_color(canvas);
        renderer.set_transparent(transparent);
        let drawn = match display_list {
            Some(list) => renderer.execute_retained(list, overlay, target),
            None => renderer.execute_with_overlay(&[], overlay, target),
        }
        .map_err(|e| EngineError::RenderError(e.to_string()));
        renderer.set_scroll_offset((0.0, 0.0));
        drawn
    }

    /// Draw `display_list` at `scroll_offset` into a headless view's
    /// texture through the window path's draw (`execute`), and write it to
    /// `path` as PPM when one is given. A headless view's own frames are
    /// drawn unscrolled; this is how a test sees a scrolled window frame.
    #[cfg(test)]
    pub(crate) fn draw_scrolled(
        &mut self,
        viewhost_id: ViewId,
        display_list: &Arc<DisplayList>,
        scroll_offset: (f32, f32),
        path: Option<&str>,
    ) -> Result<(), EngineError> {
        let (width, height) = self.surface_size(viewhost_id)?;
        let renderer = self.renderer.as_mut().expect("renderer");
        renderer.set_viewport_size(width, height);
        match path {
            None => {
                let target = self
                    .compositor
                    .get_headless_texture_view(viewhost_id)
                    .map_err(|e| EngineError::RenderError(e.to_string()))?;
                Self::execute(
                    renderer,
                    Some(display_list),
                    &[],
                    scroll_offset,
                    &target,
                    [1.0, 1.0, 1.0, 1.0],
                    false,
                )
            }
            Some(path) => {
                renderer.set_scroll_offset(scroll_offset);
                let captured = self
                    .compositor
                    .capture_frame_with_renderer(viewhost_id, path, renderer, &display_list.commands)
                    .map_err(|e| EngineError::RenderError(e.to_string()));
                renderer.set_scroll_offset((0.0, 0.0));
                captured
            }
        }
    }

    /// Wait until the GPU has run everything submitted (frame-time tests).
    #[cfg(test)]
    pub(crate) fn wait_for_gpu(&self) {
        self.compositor.device().poll(wgpu::Maintain::Wait);
    }

    /// The renderer, for tests that read its caches.
    #[cfg(test)]
    pub(crate) fn renderer_mut(&mut self) -> Option<&mut Renderer> {
        self.renderer.as_mut()
    }

    /// Draw `commands` at `viewport` into a headless view's texture and
    /// write it to `path` as PPM: what the paint tests did by reaching
    /// into the renderer and the compositor.
    #[cfg(test)]
    pub(crate) fn capture_commands(
        &mut self,
        viewhost_id: ViewId,
        viewport: (u32, u32),
        path: &str,
        commands: &[rustkit_layout::DisplayCommand],
    ) -> Result<(), EngineError> {
        let renderer = self.renderer.as_mut().expect("renderer");
        renderer.set_viewport_size(viewport.0, viewport.1);
        self.compositor
            .capture_frame_with_renderer(viewhost_id, path, renderer, commands)
            .map_err(|e| EngineError::RenderError(e.to_string()))
    }

    /// Upload images referenced in display commands to the renderer's texture cache.
    ///
    /// This scans the display list for BackgroundImage and Image commands and ensures
    /// any cached images are uploaded to the GPU before rendering.
    /// For data: URLs, images are loaded synchronously on-demand.
    ///
    /// Returns the network images the list names that are not in the cache
    /// yet: the frame is drawn without them.
    fn upload_display_list_images(
        &mut self,
        images: &ImageManager,
        list: &Arc<DisplayList>,
    ) -> Vec<Url> {
        use std::time::Duration;

        let mut missing = Vec::new();
        // Early exit if no renderer
        let Some(renderer) = &mut self.renderer else {
            return missing;
        };

        // Collect unique image URLs from display list
        // (url, image, whether it is uploaded as a mask texture)
        let mut urls_to_upload: Vec<(String, std::sync::Arc<rustkit_image::LoadedImage>, bool)> =
            Vec::new();
        let mut urls_seen = HashSet::new();
        let mut canvas_uploads = Vec::new();
        let mut video_uploads = Vec::new();
        let mut gpu_canvases: Vec<String> = Vec::new();

        // Panel edits cannot add image resources. Keep the cached image
        // positions relative to the original buffer.
        let list = list.commands.panel_edit().map_or(list, |(base, _, _)| base);
        for (url, mask) in self.image_commands.sources(list) {
            if !mask && (crate::canvas_paint::is_bitmap_key(url) || crate::media::is_video_key(url)) {
                urls_seen.insert(url.as_str());
            }

            // GPU canvas A1: the canvas's own texture, brought up to date
            // from the draws its page handed over, whether or not it is
            // uploaded already.
            if crate::canvas_paint::is_gpu_key(url) {
                gpu_canvases.push(url.clone());
                continue;
            }

            // MEDIA-AVF §3.3: a video's newest frame, posted by the page side, is
            // uploaded into the texture already under its stable key (a copy, step 1a).
            if !mask && crate::media::is_video_key(url) {
                if let Some(frame) = crate::media::frame_to_upload(url, renderer.has_image(url)) {
                    video_uploads.push((url.clone(), frame));
                }
                continue;
            }

            // Skip if already in renderer
            if if mask { renderer.has_mask_image(url) } else { renderer.has_image(url) } {
                continue;
            }

            // A canvas bitmap (STR-7b) comes from the engine's canvas
            // paints, not the image cache.
            if crate::canvas_paint::is_bitmap_key(url) {
                if let Some(frame) = crate::canvas_paint::bitmap_frame(url) {
                    canvas_uploads.push((url.clone(), frame));
                }
                continue;
            }

            // Try to parse as URL
            let Ok(parsed_url) = url::Url::parse(url) else {
                tracing::warn!(url = %rustkit_net::str_url_for_log(url), "Invalid URL for image");
                continue;
            };

            // Try to get from cache or load data: URLs synchronously
            let image = if let Some(cached) = images.get_cached(&parsed_url) {
                Some(cached)
            } else if parsed_url.scheme() == "data" {
                // For data: URLs, load synchronously since they don't require network
                match images.load_blocking(parsed_url.clone()) {
                    Ok(img) => Some(img),
                    Err(e) => {
                        tracing::warn!(?e, url = %rustkit_net::url_for_log(&parsed_url), "Failed to decode data URL image");
                        None
                    }
                }
            } else {
                // Image not cached and not a data: URL - it will render when loaded
                missing.push(parsed_url.clone());
                None
            };

            if let Some(img) = image {
                urls_to_upload.push((url.clone(), img, mask));
            }
        }

        // A canvas's earlier bitmaps go once a list no longer names them:
        // every new bitmap has a key of its own.
        // So does a video's texture (its element or its player went).
        renderer.retain_images(|key| {
            !(crate::canvas_paint::is_bitmap_key(key) || crate::media::is_video_key(key))
                || urls_seen.contains(key)
        });

        for key in gpu_canvases {
            let batches = crate::canvas_paint::take_gpu_batches(&key);
            if batches.is_empty() {
                continue;
            }
            let result = renderer.replay_canvas(&key, &batches);
            crate::canvas_paint::gpu_replayed(&key, result);
        }

        // Now upload all collected images
        let mut uploaded_count = 0;
        for (key, frame) in canvas_uploads {
            match renderer.upload_premultiplied_image(&key, frame.width, frame.height, &frame.rgba) {
                Ok(()) => uploaded_count += 1,
                Err(e) => tracing::warn!(?e, "Failed to upload a canvas bitmap"),
            }
        }
        for (key, frame) in video_uploads {
            match renderer.update_image(&key, frame.width, frame.height, &frame.rgba) {
                Ok(()) => uploaded_count += 1,
                Err(e) => tracing::warn!(?e, "Failed to upload a video frame"),
            }
        }
        for (url_str, image, mask) in urls_to_upload {
            let frame = image.current_frame(Duration::ZERO);
            let uploaded = if mask {
                renderer.upload_mask_image(&url_str, frame.width(), frame.height(), frame.data())
            } else {
                renderer.upload_image(&url_str, frame.width(), frame.height(), frame.data())
            };
            if let Err(e) = uploaded {
                tracing::warn!(?e, url = %rustkit_net::str_url_for_log(&url_str), "Failed to upload image to renderer");
            } else {
                uploaded_count += 1;
                tracing::debug!(%url_str, "Uploaded image to renderer");
            }
        }
        #[cfg(test)]
        {
            self.images_uploaded += uploaded_count;
        }
        let _ = uploaded_count;
        missing
    }

    /// Capture a frame from a view to a PPM file.
    ///
    /// This renders the current display list to an offscreen texture and saves it.
    /// This is useful for deterministic testing and visual debugging.
    /// The output is a PPM file (simple portable format).
    pub(crate) fn capture_frame(
        &mut self,
        viewhost_id: ViewId,
        display_list: Option<&DisplayList>,
        path: &str,
    ) -> Result<(), EngineError> {
        // Get surface size
        let (width, height) = self
            .compositor
            .get_surface_size(viewhost_id)
            .map_err(|e| EngineError::RenderError(e.to_string()))?;

        if width == 0 || height == 0 {
            return Err(EngineError::RenderError(
                "Cannot capture zero-size frame".into(),
            ));
        }

        // If we have a display list and renderer, render to offscreen texture
        match (display_list, &mut self.renderer) {
            (Some(display_list), Some(renderer)) => {
                // Update viewport size for correct coordinate transforms
                renderer.set_viewport_size(width, height);

                // Capture with actual display list rendering
                self.compositor
                    .capture_frame_with_renderer(
                        viewhost_id,
                        path,
                        renderer,
                        &display_list.commands,
                    )
                    .map_err(|e| EngineError::RenderError(e.to_string()))
            }
            _ => {
                // Fallback to magenta test pattern if no display list
                self.compositor
                    .capture_frame_to_file(viewhost_id, path)
                    .map_err(|e| EngineError::RenderError(e.to_string()))
            }
        }
    }

    /// Render a view's current display list to `output_path` as PNG (plus a
    /// JSON sidecar) and return the capture metadata.
    #[cfg(windows)]
    pub(crate) fn capture_screenshot(
        &mut self,
        bounds: Bounds,
        display_list: Option<&DisplayList>,
        output_path: &std::path::Path,
    ) -> Result<super::ScreenshotMetadata, EngineError> {
        if bounds.width == 0 || bounds.height == 0 {
            return Err(EngineError::RenderError(format!(
                "Cannot capture screenshot of zero-sized view: {}x{}",
                bounds.width, bounds.height
            )));
        }

        if let Some(renderer) = &mut self.renderer {
            renderer.set_viewport_size(bounds.width, bounds.height);
            let commands = display_list
                .map(|dl| dl.commands.as_slice())
                .unwrap_or(&[]);
            renderer
                .execute_and_capture(commands, output_path)
                .map_err(|e| EngineError::RenderError(e.to_string()))
        } else {
            Err(EngineError::RenderError("No renderer available".to_string()))
        }
    }
}

/// What of a [`FrameCommit`] is already on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ShownFrame {
    pub nav_generation: u64,
    pub generation: u64,
    pub scroll_offset: (f32, f32),
}

/// Whether `commit` should be drawn over `shown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresentChoice {
    /// No display list yet. Drawing this is the background, and it must not
    /// count as the frame on screen or the laid-out frame is dropped.
    WaitForLayout,
    AlreadyShown,
    Draw,
}

/// A new navigation is a different frame even when its generation and
/// scroll match the one on screen. A commit with no display list is not
/// presented.
pub(crate) fn present_choice(shown: Option<ShownFrame>, commit: &FrameCommit) -> PresentChoice {
    if commit.list.is_none() {
        return PresentChoice::WaitForLayout;
    }
    let key = ShownFrame {
        nav_generation: commit.nav_generation,
        generation: commit.generation,
        scroll_offset: commit.scroll_offset,
    };
    if shown == Some(key) {
        PresentChoice::AlreadyShown
    } else {
        PresentChoice::Draw
    }
}

/// Only the actual last successful draw can suppress a present. A resize,
/// failed draw or surface clear invalidates that proof. Comparing the lists
/// for equality is the page thread's job, never the window's.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn same_window_frame(
    previous: &FrameCommit,
    drawn: &PresentedFrame,
    next: &FrameCommit,
    arrived: impl Fn(&url::Url) -> bool,
) -> bool {
    previous.generation != next.generation
        && matches!((&previous.list, &next.list), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
        && drawn.at.elapsed() < super::PRESENTED_FRAME_MAX_AGE
        && super::same_frame(previous, drawn, next, arrived)
}

/// The window thread's surface for a page that lives on the content thread.
///
/// The NSView, the GPU surface and the renderer are created here, on the
/// thread that calls [`WindowSurface::attach`]. The page thread never sees
/// them. It publishes [`FrameCommit`]s; this draws the newest one, including
/// a commit whose only change is the scroll offset.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub struct WindowSurface {
    presenter: Presenter,
    viewhost_id: ViewId,
    id: super::EngineViewId,
    shown: Option<ShownFrame>,
    drawn: Option<PresentedFrame>,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl WindowSurface {
    /// A host view and its GPU surface in `parent`. Fails before any page
    /// state exists.
    pub fn attach(parent: WindowHandle, bounds: Bounds) -> Result<Self, EngineError> {
        let mut presenter = Presenter::new(super::EngineConfig::default().background_color)?;
        let viewhost_id = presenter.create_host_view(parent, bounds)?;
        presenter.attach_surface(viewhost_id, bounds)?;
        presenter.clear_to_background(viewhost_id)?;
        Ok(Self {
            presenter,
            viewhost_id,
            id: super::EngineViewId::new(),
            shown: None,
            drawn: None,
        })
    }

    pub fn raw_view(&self) -> isize {
        self.presenter.raw_view(self.viewhost_id)
    }

    /// The host view's id, which tags the input its NSView records.
    pub fn viewhost_id(&self) -> ViewId {
        self.viewhost_id
    }

    /// The NSView and the GPU surface take `bounds` now. The page lays out
    /// when it receives the same bounds as a message. The surface is new,
    /// so the caller draws the commit already published again: anchored at
    /// the top left, with the page's canvas colour in the area the old
    /// layout does not cover.
    pub fn resize(&mut self, bounds: Bounds) -> Result<(), EngineError> {
        self.shown = None;
        self.presenter.apply_bounds(self.viewhost_id, false, bounds)
    }

    pub fn grab_keyboard(&self) {
        self.presenter.grab_keyboard(self.viewhost_id)
    }

    /// Draw this surface transparent (CH3.A3c, the RustKit chrome over the
    /// page): the layer is not opaque, frames clear to (0, 0, 0, 0) and hold
    /// premultiplied colour. The frame on screen is cleared now and the
    /// next commit is drawn again, whatever it is.
    pub fn set_transparent(&mut self, transparent: bool) -> Result<(), EngineError> {
        self.presenter.set_transparent(self.viewhost_id, transparent);
        self.shown = None;
        self.presenter.clear_to_empty(self.viewhost_id)
    }

    /// Draw `commit` when its navigation, generation or scroll offset
    /// differs from the frame on screen. A commit that has not been laid
    /// out is not drawn and does not become the frame on screen.
    ///
    /// The commit's inputs (LAT1c) are measured by this present, or
    /// counted as `no_frame` when it draws nothing; either way the caller
    /// should not hand the same inputs in again (`FrameCommit::take_inputs`).
    pub fn present_commit(&mut self, commit: &FrameCommit, images: &ImageManager) -> Result<(), EngineError> {
        if present_choice(self.shown, commit) != PresentChoice::Draw {
            self.presenter.note_unpresented(commit);
            return Ok(());
        }
        let key = ShownFrame {
            nav_generation: commit.nav_generation,
            generation: commit.generation,
            scroll_offset: commit.scroll_offset,
        };
        if let (Some(_), Some(drawn), Some(previous)) =
            (self.shown, self.drawn.as_mut(), self.presenter.latest(self.id))
        {
            if same_window_frame(previous, drawn, commit, |url| images.is_cached(url)) {
                self.presenter.note_unpresented(commit);
                let mut stored = commit.clone();
                stored.presented();
                self.presenter.commit(self.id, stored);
                self.shown = Some(key);
                drawn.generation = key.generation;
                return Ok(());
            }
        }
        self.presenter.commit(self.id, commit.clone());
        let drawn = self.presenter.present(self.id, self.viewhost_id, false, images);
        let noted = match &drawn {
            Ok(_) => Ok(()),
            Err(error) => Err(EngineError::RenderError(error.to_string())),
        };
        self.presenter.note_render_result(self.id, &noted);
        match drawn {
            Ok(presented) => {
                self.shown = Some(key);
                self.drawn = presented;
                Ok(())
            }
            Err(error) => {
                self.drawn = None;
                self.presenter.note_unpresented(commit);
                Err(error)
            }
        }
    }
}

/// CH2.E35: a surface owns its host view. Dropping it (a closed tab, a
/// closed panel) releases the GPU surface first, then removes and releases
/// the host view and its view-host registration
/// ([`Presenter::destroy_view`]), so no shell has to tear the window or
/// view down itself. Without this the presenter's fields dropped in
/// declaration order: the view host (and the view under the swapchain)
/// before the compositor's surface.
#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Drop for WindowSurface {
    fn drop(&mut self) {
        self.shown = None;
        self.presenter.destroy_view(self.id, self.viewhost_id);
    }
}

#[cfg(test)]
mod present_choice_tests {
    use super::*;

    fn commit(nav: u64, generation: u64, laid_out: bool) -> FrameCommit {
        FrameCommit {
            generation,
            nav_generation: nav,
            list: laid_out.then(|| Arc::new(DisplayList::new())),
            root_scrollbar: None,
            wheel: Default::default(),
            scroll_offset: (0.0, 0.0),
            max_scroll_offset: (0.0, 0.0),
            laid_out_for: if laid_out { (800, 600) } else { (0, 0) },
            inputs: Vec::new(),
            inputs_unpresented: 0,
            visit: VisitTag::none(),
            canvas: [1.0, 1.0, 1.0, 1.0],
            modal_popup: false,
            web_fonts: Default::default(),
            page_work: None,
        }
    }

    fn wheel_work(dy: f32) -> Arc<crate::frame_log::PageWork> {
        Arc::new(crate::frame_log::PageWork {
            thread: "page".into(),
            view: 1,
            role: "page",
            url: String::new(),
            input: Some(crate::frame_log::InputNote {
                kind: "wheel",
                dx: 0.0,
                dy,
                phase: "none",
                events: 1,
            }),
            input_wait_ms: Some(0.0),
            dispatch_ms: 0.5,
            script_ms: 1.0,
            style_ms: 0.0,
            layout_ms: 0.0,
            paint_ms: 0.0,
            elements_restyled: 0,
            boxes_laid_out: 0,
            display_items: 0,
            layout_passes: 0,
            style_builds: 0,
            full_rebuilds: 0,
        })
    }

    /// The window side of content-thread mode (`RustKitView::harvest` and `present_latest`):
    /// each commit absorbs the one it replaces, and here that one was already drawn. Its frame's
    /// line had its page work; the next frame must not count it again (R1 on #1857: a real-window
    /// scroll of 8 x 250 px logged dy -250, -500, ... -1750 and events 1..7, one frame each).
    #[test]
    fn each_drawn_scroll_frame_carries_only_its_own_page_work() {
        let mut latest: Option<FrameCommit> = None;
        let mut logged = Vec::new();
        for step in 0..8u8 {
            let mut next = commit(1, 2, true);
            next.scroll_offset = (0.0, 250.0 * f32::from(step + 1));
            next.page_work = Some(wheel_work(-250.0));
            if let Some(older) = latest.as_mut() {
                next.absorb_undrawn(older);
            }
            let drawn = latest.insert(next);
            let work = drawn.page_work.as_ref();
            logged.push(work.map(|w| (w.input.clone(), w.script_ms)));
            drawn.presented();
        }
        for (step, line) in logged.iter().enumerate() {
            let (input, script_ms) = line.clone().expect("page work");
            let input = input.expect("an input");
            assert_eq!(
                (input.events, input.dy, script_ms),
                (1, -250.0, 1.0),
                "step {step}: {logged:?}"
            );
        }
    }

    /// A commit the window never drew hands its page work on: the frame that shows both steps
    /// counts both.
    #[test]
    fn an_undrawn_commits_page_work_rides_the_next_frame() {
        let mut older = commit(1, 2, true);
        older.page_work = Some(wheel_work(-250.0));
        let mut next = commit(1, 2, true);
        next.page_work = Some(wheel_work(-250.0));
        next.absorb_undrawn(&mut older);
        let input = next
            .page_work
            .as_ref()
            .and_then(|w| w.input.clone())
            .expect("an input");
        assert_eq!((input.events, input.dy), (2, -500.0));
    }

    #[test]
    fn a_commit_before_layout_is_not_the_frame_on_screen() {
        assert_eq!(
            present_choice(None, &commit(1, 0, false)),
            PresentChoice::WaitForLayout
        );
        // Recording that empty frame would hide the laid-out one when the
        // generation matches.
        let laid_out = commit(1, 1, true);
        assert_eq!(present_choice(None, &laid_out), PresentChoice::Draw);
    }

    #[test]
    fn a_new_navigation_is_drawn_when_the_generation_matches() {
        let shown = ShownFrame {
            nav_generation: 1,
            generation: 1,
            scroll_offset: (0.0, 0.0),
        };
        assert_eq!(
            present_choice(Some(shown), &commit(1, 1, true)),
            PresentChoice::AlreadyShown
        );
        assert_eq!(
            present_choice(Some(shown), &commit(2, 1, true)),
            PresentChoice::Draw
        );
    }
}

