//! Why a view was laid out again: the cause each `relayout` records and
//! logs, and the per-view tallies since the last navigation.
//!
//! Diagnostics only. Nothing here decides whether a relayout happens: the
//! call sites that lay out note a cause first, and `Engine::relayout` takes
//! what was noted, logs one line and counts it.

use rustkit_bindings::{MutationKind, ScriptMutations};
use std::fmt;

/// What asked for a relayout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayoutCause {
    /// The first layout of a newly committed document (`load_url`,
    /// `load_html`), deferred or not.
    InitialLoad,
    /// External stylesheets arrived (or the previous document's were
    /// cleared).
    StylesheetLoaded,
    /// Images arrived: `count` of them. Whether a decoded size changed any
    /// box is not known here (the box's size at the previous build is not
    /// kept).
    ImageLoaded { count: usize },
    /// Web fonts arrived.
    FontLoaded,
    /// Script wrote to the DOM. `kind` and `node` (`tag#id`, or just the tag
    /// when it has no id; empty for a text node) are the first write's.
    ScriptMutation { kind: MutationKind, node: String },
    /// The user scrolled and the page's scroll listeners (or the observers
    /// the scroll ticked) changed the DOM.
    Scroll,
    /// The view's bounds changed.
    Resize,
    /// A live turn ran the page's timers, network callbacks or modules and
    /// they changed the DOM.
    Timer,
    /// An IntersectionObserver or ResizeObserver callback changed the DOM
    /// after a layout.
    ObserverCallback,
    /// The hovered, pressed or focused element changed and a sheet reads it,
    /// or a pointer-move or focus event's listeners changed the DOM.
    HoverOrFocus,
    /// A click, mouse, key or form-submit event's listeners changed the DOM,
    /// or an edit changed a control's value.
    Input,
    /// A frame of a running CSS transition, or what a transition event's
    /// listeners wrote.
    Animation,
    /// Anything else, named. The name is also the key it is counted under,
    /// so it must come from a fixed set of literals, never be built at run
    /// time.
    Other(&'static str),
}

impl RelayoutCause {
    /// The snake_case kind name the log and the counters use.
    pub fn kind(&self) -> &'static str {
        match self {
            RelayoutCause::InitialLoad => "initial_load",
            RelayoutCause::StylesheetLoaded => "stylesheet_loaded",
            RelayoutCause::ImageLoaded { .. } => "image_loaded",
            RelayoutCause::FontLoaded => "font_loaded",
            RelayoutCause::ScriptMutation { .. } => "script_mutation",
            RelayoutCause::Scroll => "scroll",
            RelayoutCause::Resize => "resize",
            RelayoutCause::Timer => "timer",
            RelayoutCause::ObserverCallback => "observer_callback",
            RelayoutCause::HoverOrFocus => "hover_or_focus",
            RelayoutCause::Input => "input",
            RelayoutCause::Animation => "animation",
            RelayoutCause::Other(name) => name,
        }
    }
}

/// The HTML element names a `relayout` record may name (plus `svg` and
/// `math`). A custom element's name, or any other tag, is page text and is
/// recorded as `other`.
const HTML_ELEMENTS: [&str; 115] = [
    "a", "abbr", "address", "area", "article", "aside", "audio", "b", "base", "bdi", "bdo",
    "blockquote", "body", "br", "button", "canvas", "caption", "cite", "code", "col",
    "colgroup", "data", "datalist", "dd", "del", "details", "dfn", "dialog", "div", "dl", "dt",
    "em", "embed", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4",
    "h5", "h6", "head", "header", "hgroup", "hr", "html", "i", "iframe", "img", "input", "ins",
    "kbd", "label", "legend", "li", "link", "main", "map", "mark", "menu", "meta", "meter",
    "nav", "noscript", "object", "ol", "optgroup", "option", "output", "p", "picture", "pre",
    "progress", "q", "rp", "rt", "ruby", "s", "samp", "script", "search", "section", "select",
    "slot", "small", "source", "span", "strong", "style", "sub", "summary", "sup", "table",
    "tbody", "td", "template", "textarea", "tfoot", "th", "thead", "time", "title", "tr",
    "track", "u", "ul", "var", "video", "wbr", "svg", "math", "center",
];

impl RelayoutCause {
    /// The cause as an Inspector `relayout` record shows it: engine words
    /// and numbers only. A script write is its kind and, when it was to an
    /// element, the element's tag if it is one of [`HTML_ELEMENTS`] (else
    /// `other`); never its `id`, class or attributes, which page script
    /// chooses. (The `relayout cause=` log line keeps the `tag#id` label.)
    pub fn record_label(&self) -> String {
        match self {
            RelayoutCause::ScriptMutation { kind, node } if node.is_empty() => {
                format!("script_mutation({})", kind.as_str())
            }
            RelayoutCause::ScriptMutation { kind, node } => {
                // `node` is `tag#id` or `tag`: the tag is what precedes the
                // first `#`. A tag that itself holds a `#` reads as the name
                // before it, which is still only ever a listed name.
                let tag = node.split('#').next().unwrap_or("");
                let tag = HTML_ELEMENTS
                    .iter()
                    .find(|known| known.eq_ignore_ascii_case(tag))
                    .copied()
                    .unwrap_or("other");
                format!("script_mutation({}@{tag})", kind.as_str())
            }
            cause => cause.to_string(),
        }
    }
}

impl fmt::Display for RelayoutCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RelayoutCause::ImageLoaded { count } => write!(f, "image_loaded(count={count})"),
            RelayoutCause::ScriptMutation { kind, node } if node.is_empty() => {
                write!(f, "script_mutation({})", kind.as_str())
            }
            RelayoutCause::ScriptMutation { kind, node } => {
                write!(f, "script_mutation({}@{node})", kind.as_str())
            }
            RelayoutCause::Other(name) => write!(f, "other({name})"),
            cause => f.write_str(cause.kind()),
        }
    }
}

/// Counts by name, in first-seen order (a handful of entries at most).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CauseCounts(Vec<(&'static str, u32)>);

impl CauseCounts {
    pub fn add(&mut self, name: &'static str, n: u32) {
        match self.0.iter_mut().find(|(k, _)| *k == name) {
            Some((_, count)) => *count = count.saturating_add(n),
            None => self.0.push((name, n)),
        }
    }

    pub fn get(&self, name: &str) -> u32 {
        self.0
            .iter()
            .find(|(k, _)| *k == name)
            .map_or(0, |(_, n)| *n)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'static str, u32)> + '_ {
        self.0.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for CauseCounts {
    /// `{script_mutation:3,image_loaded:1}`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{")?;
        for (i, (name, n)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            write!(f, "{name}:{n}")?;
        }
        f.write_str("}")
    }
}

/// The causes noted on a view since its last relayout: the first, and a
/// count per kind. Script writes count once each under `script_mutation`,
/// with their own kinds in `mutations`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingCauses {
    pub first: Option<RelayoutCause>,
    pub counts: CauseCounts,
    pub mutations: CauseCounts,
}

impl PendingCauses {
    pub fn note(&mut self, cause: RelayoutCause) {
        self.counts.add(cause.kind(), 1);
        if self.first.is_none() {
            self.first = Some(cause);
        }
    }

    /// Note script's DOM writes since the last take, under `trigger` (what
    /// ran the script) when there is one. Writes the tally does not see (an
    /// embedder `mark_dirty`) leave only the trigger.
    pub fn note_script(&mut self, trigger: Option<RelayoutCause>, writes: ScriptMutations) {
        if let Some(trigger) = trigger {
            self.note(trigger);
        }
        let Some((kind, node)) = writes.first.clone() else {
            return;
        };
        self.counts.add("script_mutation", writes.total());
        for kind in MutationKind::ALL {
            let n = writes.count(kind);
            if n > 0 {
                self.mutations.add(kind.as_str(), n);
            }
        }
        if self.first.is_none() {
            self.first = Some(RelayoutCause::ScriptMutation { kind, node });
        }
    }

    pub fn is_empty(&self) -> bool {
        self.first.is_none()
    }
}

/// Desktop content threads write to a synchronous console. Sample routine
/// detail there, leaving load, resize and the headless measurement tools
/// intact. The frame logger and the per-document counters see every event.
pub(crate) fn detail(
    state: &std::cell::Cell<(Option<std::time::Instant>, u32)>,
    cause: &'static str,
    now: std::time::Instant,
    slow: bool,
) -> Option<u32> {
    static ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if matches!(cause, "initial_load" | "resize")
        || *ALL.get_or_init(|| std::env::var("HIWAVE_RELAYOUT_LOG").is_ok_and(|v| v == "1"))
        || super::frame_log::enabled()
        // A slow relayout is the one a hand run needs the reason of: sampling only drops cheap lines.
        || slow
    {
        return Some(0);
    }
    sample_detail(state, now)
}

fn sample_detail(
    state: &std::cell::Cell<(Option<std::time::Instant>, u32)>,
    now: std::time::Instant,
) -> Option<u32> {
    let (last, omitted) = state.get();
    if last.is_some_and(|at| now.saturating_duration_since(at).as_secs() == 0) {
        state.set((last, omitted.saturating_add(1)));
        None
    } else {
        state.set((Some(now), 0));
        Some(omitted)
    }
}

/// A relayout slower than this (took or build, ms) is always logged.
pub(crate) const SLOW_RELAYOUT_MS: f64 = 50.0;

/// Whether a relayout is slow enough that its line is never sampled away.
pub(crate) fn is_slow(took_ms: f64, build_ms: f64) -> bool {
    took_ms > SLOW_RELAYOUT_MS || build_ms > SLOW_RELAYOUT_MS
}

#[test]
fn a_slow_relayout_is_never_omitted_and_leaves_the_count_alone() {
    let state = std::cell::Cell::default();
    let now = std::time::Instant::now();
    assert_eq!(detail(&state, "scroll", now, false), Some(0));
    assert_eq!(detail(&state, "scroll", now, false), None);
    assert_eq!(detail(&state, "hover_or_focus", now, false), None);
    assert_eq!(detail(&state, "hover_or_focus", now, true), Some(0), "slow lines always log");
    let later = now + std::time::Duration::from_secs(1);
    assert_eq!(detail(&state, "scroll", later, false), Some(2), "the cheap ones are still counted");
    assert!(is_slow(50.1, 0.0) && is_slow(1.0, 188.0) && !is_slow(50.0, 49.9));
}

#[test]
fn routine_detail_counts_omitted_relayouts() {
    let state = std::cell::Cell::default();
    let now = std::time::Instant::now();
    assert_eq!(sample_detail(&state, now), Some(0));
    for _ in 0..60 {
        assert_eq!(sample_detail(&state, now), None);
    }
    assert_eq!(sample_detail(&state, now + std::time::Duration::from_secs(1)), Some(60));
}

/// A view's relayouts since its current document was committed, by cause.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RelayoutStats {
    /// Relayouts that completed.
    pub relayouts: u32,
    /// Relayouts by their first cause's kind (these sum to `relayouts`).
    pub by_first_cause: CauseCounts,
    /// Every cause noted, summed over all relayouts.
    pub by_cause: CauseCounts,
    /// Script DOM writes behind the relayouts, by mutation kind.
    pub mutations: CauseCounts,
    /// Relayouts whose build took the kept box tree.
    pub trees_reused: u32,
    /// Relayouts that kept the laid-out tree: the build changed only what
    /// is painted, so the layout pass was skipped.
    pub layouts_skipped: u32,
    /// Synchronous reads that laid out only the resized block.
    pub block_resizes: u64,
    /// Published frames with background commands patched in the retained list.
    pub background_patches: u64,
    /// Measured edits with a new hit-test tree and the same display list.
    pub lists_reused: u64,
    /// Animation frames painted without a relayout (LAT2): every value
    /// the frame moved was paint, copied onto the laid-out boxes.
    pub animation_frames_painted: u32,
    /// Display lists built again over the same boxes for an element scroll,
    /// a canvas that drew or a scrollbar's hover (`relist_after_element_scroll`).
    pub relists: u32,
    /// Element scrolls published by replacing only the scroller's command range.
    pub panel_edits: u32,
    /// Time spent in them: the restyle, the patch and the display list
    /// (the commit to the presenter is not counted).
    pub animation_paint_ms: f64,
    /// MEDIA-AVF §3.3: frames presented for a new video frame alone, with no build and
    /// no layout.
    pub video_frames_presented: u32,
    /// Forced layouts: script read geometry after a DOM write in the same
    /// task, so the page was laid out (not painted) for the read.
    pub forced_layouts: u64,
    /// LAT19: reads after a paint-only Web Animations write answered from
    /// an animation frame over the published boxes instead of a build.
    pub forced_frames: u64,
    /// REBUILD-AUDIT-READS: reads of computed style alone after a write, answered from a
    /// style-only build (the cascade, no layout pass) instead of a forced layout, and their
    /// time in milliseconds. Not in `forced_layouts` or `forced_ms`.
    pub forced_styles: u64,
    pub forced_style_ms: f64,
    /// Their time in milliseconds (LAT7; LAT1's sizing input).
    pub forced_ms: f64,
    /// Time spent in them, layout and the paint it ends with.
    pub total_ms: f64,
    /// The most recent relayout's first cause.
    pub last: Option<RelayoutCause>,
    /// The most recent relayout's build stage, in milliseconds: the whole
    /// tree, or on a pointer restyle's short path the two builds of the
    /// restyled subtrees (`build_ms` of the relayout log line).
    pub last_build_ms: f64,
    /// The most recent relayout's inline svg pre-pass, in milliseconds
    /// (`svg_ms` of the relayout log line).
    pub last_svg_ms: f64,
    /// The most recent relayout's inline svgs serialized afresh (key lookup and parse count one each;
    /// `svg_markups` of the relayout log line), and the svgs its pre-pass looked at (`svg_keys`).
    pub last_svg_markups: u32,
    pub last_svg_keys: u32,
    /// The most recent relayout's layout stage, in milliseconds (INC5's
    /// timing; under `RUSTKIT_INCREMENTAL_LAYOUT=verify` both passes).
    pub last_layout_ms: f64,
    /// LPF1: relayouts asked for by script style writes that built only the written elements and
    /// patched their paint onto the laid-out boxes (no full build, no layout).
    pub script_restyles: u32,
    /// The child nodes the last such restyle's build went into (its cost, in elements).
    pub last_restyle_walked: usize,
}

impl RelayoutStats {
    pub fn record(&mut self, causes: &PendingCauses, tree_reused: bool, took_ms: f64) {
        self.relayouts = self.relayouts.saturating_add(1);
        if let Some(first) = &causes.first {
            self.by_first_cause.add(first.kind(), 1);
        }
        for (name, n) in causes.counts.iter() {
            self.by_cause.add(name, n);
        }
        for (name, n) in causes.mutations.iter() {
            self.mutations.add(name, n);
        }
        if tree_reused {
            self.trees_reused = self.trees_reused.saturating_add(1);
        }
        self.total_ms += took_ms;
        self.last = causes.first.clone();
    }
}

/// The document URL as the navigation summary logs it: origin and path for
/// a network URL, never its query or fragment (they can carry tokens).
/// `about:` keeps the first 32 characters of its path; any other scheme
/// (`file:`, `data:`, `blob:`, ...) logs the scheme alone, since its path
/// can be a local path, a whole document or another URL.
pub(crate) fn summary_url(url: &url::Url) -> String {
    match url.scheme() {
        "http" | "https" | "ws" | "wss" => {
            format!("{}{}", url.origin().ascii_serialization(), url.path())
        }
        "about" => {
            let path: String = url.path().chars().take(32).collect();
            format!("about:{path}")
        }
        scheme => format!("{scheme}:"),
    }
}

thread_local! {
    /// Whether the last `build_layout_from_document` on this thread took the
    /// kept box tree instead of walking the DOM. The engine is single
    /// threaded; `relayout` reads it right after its own build.
    static LAST_BUILD_REUSED_TREE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the last `build_layout_from_document` on this thread ran under a restyle build
    /// (`RESTYLE_BUILD`): it visited only the written elements and the path down to them. A
    /// kept-tree splice starts its restyle build inside `with_building`, after the wrapper looked.
    static LAST_BUILD_PARTIAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn set_last_build_reused_tree(reused: bool) {
    LAST_BUILD_REUSED_TREE.with(|c| c.set(reused));
}

pub(crate) fn set_last_build_partial(partial: bool) {
    LAST_BUILD_PARTIAL.with(|c| c.set(partial));
}

pub(crate) fn last_build_partial() -> bool {
    LAST_BUILD_PARTIAL.with(|c| c.get())
}

pub(crate) fn last_build_reused_tree() -> bool {
    LAST_BUILD_REUSED_TREE.with(|c| c.get())
}

/// The stages a relayout is timed by, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The box tree from the DOM (`build_layout_tree`), or a pointer
    /// restyle's subtree builds.
    Build,
    /// Laying the tree out (`layout_compute`).
    Layout,
    /// The display list from the laid-out tree (`build_display_list`).
    DisplayList,
    /// The geometry and computed-style maps script reads.
    Snapshot,
    /// Drawing the display list (`render`).
    Render,
    /// The inline svg pre-pass before the build: the author paint styles
    /// of svg elements and each inline `<svg>`'s markup and parse (LAT4b).
    Svg,
}

/// Milliseconds one relayout spent in each stage. A stage that ran more
/// than once (a pointer restyle that fell back to a full build) is summed;
/// one that did not run is 0.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StageMs {
    pub build: f64,
    pub layout: f64,
    pub display_list: f64,
    pub snapshot: f64,
    pub render: f64,
    pub svg: f64,
    /// Inline svgs the pre-pass serialized afresh (key lookup and parse count one each) this relayout.
    pub svg_markups: u32,
    /// Inline svgs the pre-pass looked at (0 when nothing changed since its last pass).
    pub svg_keys: u32,
}

impl StageMs {
    fn add(&mut self, stage: Stage, ms: f64) {
        let slot = match stage {
            Stage::Build => &mut self.build,
            Stage::Layout => &mut self.layout,
            Stage::DisplayList => &mut self.display_list,
            Stage::Snapshot => &mut self.snapshot,
            Stage::Render => &mut self.render,
            Stage::Svg => &mut self.svg,
        };
        *slot += ms;
    }
}

impl fmt::Display for StageMs {
    /// `build_ms=1.0 layout_ms=2.0 display_list_ms=0.5 snapshot_ms=0.1 render_ms=3.0 svg_ms=0.2`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "build_ms={:.1} layout_ms={:.1} display_list_ms={:.1} snapshot_ms={:.1} render_ms={:.1} svg_ms={:.1}",
            self.build, self.layout, self.display_list, self.snapshot, self.render, self.svg
        )
    }
}

thread_local! {
    /// The stage times of the relayout running on this thread.
    /// `Engine::relayout` clears it before its build and takes it after
    /// its paint; a render outside a relayout adds to it and is cleared
    /// unread.
    static STAGE_MS: std::cell::Cell<StageMs> = const {
        std::cell::Cell::new(StageMs {
            build: 0.0,
            layout: 0.0,
            display_list: 0.0,
            snapshot: 0.0,
            render: 0.0,
            svg: 0.0,
            svg_markups: 0,
            svg_keys: 0,
        })
    };
}

/// Times one stage until it is dropped: two `Instant` reads and a
/// thread-local add, nothing else.
pub(crate) struct StageTimer {
    stage: Stage,
    started: std::time::Instant,
}

pub(crate) fn time_stage(stage: Stage) -> StageTimer {
    // P4 work counters: every style build is timed as a build stage.
    if matches!(stage, Stage::Build) {
        crate::work_counters::count(|c| c.style_recalcs += 1);
    }
    StageTimer {
        stage,
        started: std::time::Instant::now(),
    }
}

impl Drop for StageTimer {
    fn drop(&mut self) {
        let ms = self.started.elapsed().as_secs_f64() * 1000.0;
        if matches!(self.stage, Stage::Snapshot) {
            SNAPSHOT_TOTAL_MS.with(|t| t.set(t.get() + ms));
        }
        STAGE_MS.with(|c| {
            let mut stages = c.get();
            stages.add(self.stage, ms);
            c.set(stages);
        });
        // The same figure goes to the window-hold breakdown (W-gate),
        // which has no svg stage: that time stays in its `other_ms`.
        let hold = match self.stage {
            Stage::Build => crate::wgate::HoldStage::Build,
            Stage::Layout => crate::wgate::HoldStage::Layout,
            Stage::DisplayList => crate::wgate::HoldStage::DisplayList,
            Stage::Snapshot => crate::wgate::HoldStage::Snapshot,
            Stage::Render => crate::wgate::HoldStage::Render,
            Stage::Svg => {
                crate::wgate::add_svg_total(ms);
                return;
            }
        };
        crate::wgate::add(hold, ms);
    }
}

thread_local! {
    /// Every snapshot stage on this thread, never reset (LAT8's tests and
    /// measurement read the difference across turns).
    static SNAPSHOT_TOTAL_MS: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// The snapshot stage's time on this thread so far, in ms.
#[cfg(test)]
pub(crate) fn snapshot_total_ms() -> f64 {
    SNAPSHOT_TOTAL_MS.with(|t| t.get())
}

/// The inline svg pre-pass's work for the relayout running on this thread: svgs it looked at and
/// svgs it serialized afresh (key lookup and parse count one each): `svg_keys=` and `svg_markups=` of the
/// relayout log line.
pub(crate) fn count_svg_work(keys: u32, markups: u32) {
    STAGE_MS.with(|c| {
        let mut stages = c.get();
        stages.svg_keys += keys;
        stages.svg_markups += markups;
        c.set(stages);
    });
}

/// The stage times since the last take, left as they are (a forced read reads them before and
/// after its build: the difference is that build's).
pub(crate) fn stage_ms_so_far() -> StageMs {
    STAGE_MS.with(|c| c.get())
}

/// The stage times since the last take, and a fresh start.
pub(crate) fn take_stage_ms() -> StageMs {
    STAGE_MS.with(|c| c.replace(StageMs::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_timers_add_up_per_stage_until_taken() {
        take_stage_ms();
        drop(time_stage(Stage::Build));
        {
            let _t = time_stage(Stage::Render);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let taken = take_stage_ms();
        assert!(taken.render >= 2.0, "{taken}");
        assert_eq!(taken.layout, 0.0);
        assert_eq!(take_stage_ms(), StageMs::default(), "a take clears them");
        let shown = StageMs {
            build: 1.0,
            layout: 2.04,
            display_list: 0.5,
            snapshot: 0.0,
            render: 3.0,
            svg: 0.25,
            ..StageMs::default()
        }
        .to_string();
        assert_eq!(
            shown,
            "build_ms=1.0 layout_ms=2.0 display_list_ms=0.5 snapshot_ms=0.0 render_ms=3.0 svg_ms=0.2"
        );
    }

    #[test]
    fn the_summary_url_drops_the_query_and_fragment() {
        let url = |s: &str| summary_url(&url::Url::parse(s).unwrap());
        assert_eq!(
            url("https://example.com:8443/a/b?token=secret#frag"),
            "https://example.com:8443/a/b"
        );
        assert_eq!(
            url("http://user:pass@example.com/path?q=1"),
            "http://example.com/path",
            "userinfo must not reach the log"
        );
        assert_eq!(
            url("wss://chat.example/socket?token=x"),
            "wss://chat.example/socket"
        );
        assert_eq!(url("ws://chat.example/socket"), "ws://chat.example/socket");
        assert_eq!(url("about:blank"), "about:blank");
        assert_eq!(
            url("about:a-very-long-about-path-that-exceeds-thirty-two-chars"),
            "about:a-very-long-about-path-that-exce",
            "about: keeps at most 32 path characters"
        );
        assert_eq!(
            url("data:text/html,<p>a long inline document body here</p>"),
            "data:"
        );
        assert_eq!(url("file:///Users/someone/page.html"), "file:");
        assert_eq!(url("blob:https://a.example/0b5e-uuid"), "blob:");
        assert_eq!(url("javascript:alert(1)"), "javascript:");
    }

    #[test]
    fn first_cause_is_kept_and_kinds_are_counted() {
        let mut p = PendingCauses::default();
        p.note(RelayoutCause::HoverOrFocus);
        p.note(RelayoutCause::ImageLoaded { count: 2 });
        p.note(RelayoutCause::HoverOrFocus);
        assert_eq!(p.first, Some(RelayoutCause::HoverOrFocus));
        assert_eq!(p.counts.to_string(), "{hover_or_focus:2,image_loaded:1}");
    }

    #[test]
    fn script_writes_count_each_and_name_the_first() {
        let mut p = PendingCauses::default();
        p.note_script(None, ScriptMutations::default());
        assert!(p.is_empty(), "no trigger and no writes notes nothing");
        let mut w = ScriptMutations::default();
        w.record(MutationKind::Attribute, || "div#main".into());
        w.record(MutationKind::ChildList, || {
            unreachable!("only the first is named")
        });
        w.record(MutationKind::Attribute, || unreachable!());
        p.note_script(None, w.clone());
        assert_eq!(
            p.first,
            Some(RelayoutCause::ScriptMutation {
                kind: MutationKind::Attribute,
                node: "div#main".into()
            })
        );
        assert_eq!(p.counts.to_string(), "{script_mutation:3}");
        assert_eq!(p.mutations.to_string(), "{attribute:2,child_list:1}");

        let mut q = PendingCauses::default();
        q.note_script(Some(RelayoutCause::Scroll), w);
        assert_eq!(
            q.first,
            Some(RelayoutCause::Scroll),
            "the trigger comes first"
        );
        assert_eq!(q.counts.to_string(), "{scroll:1,script_mutation:3}");
    }

    #[test]
    fn causes_display_with_their_detail() {
        let shown = [
            RelayoutCause::InitialLoad.to_string(),
            RelayoutCause::ImageLoaded { count: 3 }.to_string(),
            RelayoutCause::ScriptMutation {
                kind: MutationKind::Style,
                node: "p#x".into(),
            }
            .to_string(),
            RelayoutCause::ScriptMutation {
                kind: MutationKind::Text,
                node: String::new(),
            }
            .to_string(),
            RelayoutCause::Other("embedder").to_string(),
        ];
        assert_eq!(
            shown,
            [
                "initial_load",
                "image_loaded(count=3)",
                "script_mutation(style@p#x)",
                "script_mutation(text)",
                "other(embedder)",
            ]
        );
    }

    /// Fourth R1 hold @ 47fc7abb: a record names no id, and a tag only
    /// when it is a listed HTML element.
    #[test]
    fn the_record_label_holds_no_page_text() {
        let write = |kind, node: &str| RelayoutCause::ScriptMutation { kind, node: node.into() }.record_label();
        assert_eq!(write(MutationKind::Attribute, "div#sid=COOKIEVALUE"), "script_mutation(attribute@div)");
        assert_eq!(write(MutationKind::Style, "P#x"), "script_mutation(style@p)");
        assert_eq!(write(MutationKind::ChildList, "x-cookievalue#el"), "script_mutation(child_list@other)");
        assert_eq!(write(MutationKind::FormValue, "my-widget"), "script_mutation(form_value@other)");
        assert_eq!(write(MutationKind::Text, ""), "script_mutation(text)");
        assert_eq!(RelayoutCause::ImageLoaded { count: 2 }.record_label(), "image_loaded(count=2)");
        assert_eq!(RelayoutCause::Other("embedder").record_label(), "other(embedder)");
        assert_eq!(RelayoutCause::Timer.record_label(), "timer");
    }

    #[test]
    fn stats_sum_by_first_cause_and_by_every_cause() {
        let mut stats = RelayoutStats::default();
        let mut a = PendingCauses::default();
        a.note(RelayoutCause::InitialLoad);
        stats.record(&a, false, 2.0);
        let mut b = PendingCauses::default();
        b.note(RelayoutCause::Timer);
        let mut w = ScriptMutations::default();
        w.record(MutationKind::Text, String::new);
        b.note_script(None, w);
        stats.record(&b, true, 1.5);
        assert_eq!(stats.relayouts, 2);
        assert_eq!(stats.by_first_cause.to_string(), "{initial_load:1,timer:1}");
        assert_eq!(
            stats.by_cause.to_string(),
            "{initial_load:1,timer:1,script_mutation:1}"
        );
        assert_eq!(stats.mutations.to_string(), "{text:1}");
        assert_eq!(stats.trees_reused, 1);
        assert_eq!(stats.total_ms, 3.5);
    }
}
