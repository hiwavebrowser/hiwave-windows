use super::mutate::adopt_template_contents;
use super::types::{
    BoxGeometry, ComputedLines, ForcedLayout, HitTester, PendingGeometry, SelectorMatchFn,
    SharedAnimatedStyles, SharedElementScrolls, TextRects,
};
use crate::MutationLog;
use rustkit_dom::{Document, Node, NodeId, NodeType};
use rustkit_js::JsValue;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The document the host functions read, and its generation.
#[derive(Default)]
pub(crate) struct DomHost {
    pub(super) document: Option<Rc<Document>>,
    /// DOM-NODE-TABLE: detached roots with wrappers that something in Rust still held at the last
    /// sweep (their wrappers stay strong); looked at again at every sweep.
    pub(super) held_roots: RefCell<Vec<std::rc::Weak<Node>>>,
    pub(super) generation: u32,
    /// The injected selector matcher (`DomBindings::set_selector_matcher`).
    pub(crate) matcher: Option<SelectorMatchFn>,
    /// Where each element's box is, by NodeId; empty until the engine has
    /// laid the page out (`DomBindings::set_geometry`).
    pub(crate) geometry: HashMap<usize, BoxGeometry>,
    /// The computed style of each laid-out element, by NodeId, as
    /// `name\tvalue` lines (`DomBindings::set_computed_styles`); with
    /// `computed_lines`, the elements read so far.
    pub(crate) computed: RefCell<HashMap<usize, String>>,
    /// Formats an element's computed style of the last layout on its first
    /// read (`DomBindings::set_computed_lines`, LAT8).
    pub(crate) computed_lines: Option<ComputedLines>,
    /// REBUILD-AUDIT-READS: the computed style of the last style-only build (`force_style`),
    /// formatted per element on its first read like `computed_lines`, and the elements read so
    /// far. Read only while `DirtyMark::style_fresh` (no write and no layout since).
    pub(crate) style_lines: Option<ComputedLines>,
    pub(crate) style_computed: RefCell<HashMap<usize, String>>,
    /// What builds `geometry` and `computed` from the last layout, until
    /// script first reads either (`DomBindings::set_geometry_source`).
    pub(crate) geometry_source: Option<PendingGeometry>,
    /// How many times a pending source was built (`DomBindings::geometry_builds`).
    pub(crate) geometry_builds: u64,
    /// Bumped by each published layout or computed-style table: what the observer tick reads
    /// (`DomBindings::observer_key`) has changed when it moves.
    pub(crate) layout_epoch: u64,
    /// Lays out the document the engine last published a layout of.
    pub(crate) forced_layout: Option<ForcedLayout>,
    /// LAT22 probe: the element of the geometry read in progress.
    pub(crate) forced_read_node: Option<usize>,
    /// FORCED-SUBTREE-BUILD: the page's `MutationLog` (shared with `DomBindings`). A forced build
    /// is handed its forced suffix (`ControlWrites::log_since`, `MutationLog::forced_since`): the
    /// writes since the tree it may splice into was built. `forced_unlogged_epoch` is the dirty
    /// mark's unlogged count then: a mark with no record since makes the suffix full (#2945).
    pub(crate) mutation_log: Option<Rc<RefCell<MutationLog>>>,
    pub(crate) forced_unlogged_epoch: u64,
    /// Forced layouts since the engine last took the count
    /// (`DomBindings::take_forced_layouts`).
    pub(crate) forced_layouts: u64,
    /// The forced layouts against this task's budget, and their time (ms,
    /// for the decline log), since the engine last published a layout or
    /// took the count.
    pub(super) forced_in_task: u64,
    pub(super) forced_ms: f64,
    /// The forced layouts since the engine last took the count, by cause,
    /// with their time (`DomBindings::take_forced_report`).
    pub(super) forced_report: crate::ForcedLayoutReport,
    /// Whether the page's sheets have a `:has()` rule now (the engine's
    /// rule index), so a write deep in a subtree can restyle an ancestor.
    /// `None` until the engine installs it: assumed yes.
    pub(crate) has_rules: Option<Rc<dyn Fn() -> bool>>,
    /// IDLE-RELAYOUT F3: whether a sheet of the page (the document's, or a shadow tree's) uses
    /// `:defined`, so `customElements.define` can change which rules match. `None` until the
    /// engine installs it: assumed yes.
    pub(crate) defined_rules: Option<Rc<dyn Fn(&Document) -> bool>>,
    /// Whether some rule of the page's sheets reads the `style` attribute (`[style*=..]`) or
    /// uses `:has()` (the engine's rule index), so an inline style write can change which rules
    /// match. `None` until the engine installs it: assumed yes (TREE-REUSE step (2)).
    pub(crate) style_attr_rules: Option<Rc<dyn Fn(&Rc<Node>, Option<&str>, Option<&str>) -> bool>>,
    /// C2X-ROOT-CLASS-PAINT: whether a change of the class named can switch only paint (every
    /// rule of the page's sheets naming it declares colours only, no selector reads the `class`
    /// attribute, no shadow trees: the engine's rule index). `None` until the engine installs
    /// it: assumed no.
    pub(crate) paint_classes: Option<Rc<dyn Fn(&str) -> bool>>,
    /// CNN-REPLAY-30S: whether a rule of the document's sheets can read an attribute (lowercased
    /// name): a selector names it, or a value uses `attr()`. `None` until the engine installs it:
    /// assumed yes.
    pub(crate) attr_rules: Option<Rc<dyn Fn(&str) -> bool>>,
    /// STYLE-PAINT-CHECK: what the uses of a custom property that can see the node read
    /// (`custom_property_reads`): the read bits when every use of `var(--name)` in a sheet or an
    /// inline style that can reach the node or its subtree is in a paint property's value, `None`
    /// when one may move a box. `None` until the engine installs it: assumed to move one.
    #[allow(clippy::type_complexity)]
    pub(crate) custom_property_uses: Option<Rc<dyn Fn(&Rc<Node>, &str) -> Option<u8>>>,
    /// REBUILD-AUDIT-READS: whether the page's sheets have an `@container` rule (as of the last
    /// build, the style-only ones included). A style-only build answers container queries with
    /// the last layout's container sizes, so with one a read of style alone lays out as before.
    /// `None` until the engine installs it: assumed yes.
    pub(crate) container_rules: Option<Rc<dyn Fn() -> bool>>,
    /// YAHOO-Y1: the engine's flags for hidden subtrees' styles
    /// (`DomBindings::set_hidden_styles`). A computed read of an element
    /// under `display: none` or in `<head>` that no build styled sets
    /// `wanted` and forces that build.
    pub(crate) hidden_styles: Option<Rc<crate::HiddenStyles>>,
    /// A read already forced a build for hidden styles since this layout
    /// was published: the next miss answers from the fallback, so a
    /// page that reads an element no build styles cannot force a build
    /// per read.
    pub(crate) hidden_retried: bool,
    /// NATIVE-SETPROPERTY: each element's inline declarations as last parsed, with the attribute text
    /// they were parsed from (`style_decls`). A pure function of the text, so an entry is right for any
    /// element whose attribute holds that text; at most `STYLE_DECLS_KEPT` are kept.
    pub(super) style_cache: RefCell<HashMap<usize, (String, Rc<Vec<crate::inline_style::Decl>>)>>,
    /// Whether a read since the count was taken answered from the last
    /// layout instead (budget spent, or the build state busy): logged once.
    pub(super) forced_declined: bool,
    /// The view's scroll, in the same coordinates as `geometry`, so a
    /// viewport point can be turned into a document point.
    pub(super) scroll: (f32, f32),
    /// The view's element scroll offsets (web_scroll.js).
    pub(crate) element_scrolls: SharedElementScrolls,
    /// The view's animated-style layer and CSS animations (web_animations.js).
    pub(crate) animated: SharedAnimatedStyles,
    /// The scroll state `window.scrollTo` clamps against (web_scroll.rs);
    /// a forced layout moves its maximum.
    pub(crate) scroll_state: crate::web_scroll::SharedScroll,
    /// Layout hit test `(viewport x, viewport y, scroll) -> node id`,
    /// installed with a layout. Absent until then: a point answers null.
    pub(super) hit_tester: Option<HitTester>,
    /// Something on the page can hear the user's wheel: a `wheel` or
    /// `mousewheel` listener, or an `onwheel` / `onmousewheel` handler
    /// (assigned, or an attribute). Without one a scroll runs no script.
    pub(super) wants_wheel: std::cell::Cell<bool>,
    /// One of those can cancel it: a listener that is not passive, or a
    /// handler (never passive). Without one the engine does not ask which
    /// listeners are on the path; the wheel goes after the scroll.
    pub(super) wheel_blocking: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// A wheel handler attribute (`onwheel`, `onmousewheel`) was parsed or
    /// written in this document: it can hear and cancel the wheel.
    pub(super) wheel_handler_attribute: std::cell::Cell<bool>,
    /// The layout's text geometry (`TextRects`), installed with a layout.
    pub(super) text_rects: Option<TextRects>,
    /// HTML §4.10.5.4 "dirty value" of the `<input>`/`<textarea>` controls
    /// that script or the user changed, by NodeId. A control missing here
    /// shows its default value (the `value` attribute, or a textarea's text).
    pub(super) values: HashMap<usize, String>,
    /// Script value writes the engine has not yet copied into its edit
    /// state, which is what layout paints (`DomBindings::take_value_writes`).
    pub(super) value_writes: Vec<(usize, String)>,
    /// Checkedness changes the engine has not yet taken
    /// (`DomBindings::take_checked_writes`): (NodeId, the control's
    /// checkedness, or `None` when it follows its `checked` attribute
    /// again). The state itself is script's (web_forms.js).
    pub(super) checked_writes: Vec<(usize, Option<bool>)>,
    /// The checkedness script holds for each control that no longer
    /// follows its `checked` attribute, by NodeId. The selector matcher
    /// reads it, so `:checked` in a query answers what the page paints.
    pub(super) checked: HashMap<usize, bool>,
    /// Forms whose `submit` event was not cancelled, with the button that
    /// submitted each, by NodeId (`DomBindings::take_submit_requests`).
    pub(super) submit_requests: Vec<(usize, Option<usize>)>,
    /// URLs script asked this document to navigate to (`location.href =`,
    /// `link.click()`, `form.submit()`), oldest first
    /// (`DomBindings::take_navigation_requests`).
    /// Each with whether it replaces the current history entry.
    pub(super) navigation_requests: Vec<(String, bool)>,
    /// `window.stop()` ran since the engine last looked (`DomBindings::take_stop_request`).
    pub(super) stop_requested: bool,
    /// `window.stop()` stopped this document's parser (the engine says so): its `DOMContentLoaded`
    /// and `load` never fire.
    pub(super) parser_stopped: bool,
    /// The `<img>` elements (node ids) whose `src` script had written when `window.stop()` was
    /// called, moved out of `image_writes` at that moment: what stop let go of. A write after it
    /// stays in `image_writes` and loads.
    pub(super) stopped_writes: Vec<usize>,
    /// What asked for each of `navigation_requests` (its kind: `link`, `assign`,
    /// `replace`, `reload`, `refresh`) and the page's frames then (NAV-FORMS).
    pub(super) navigation_initiators: Vec<(String, Vec<rustkit_js::ScriptFrame>)>,
    /// Each of `navigation_requests`' own referrer policy: a link's `rel=noreferrer` or
    /// `referrerpolicy`, else empty (the page's).
    pub(super) navigation_policies: Vec<String>,
    /// The policy of the last navigation request taken (`DomBindings::take_navigation_referrer_policy`).
    pub(super) taken_policy: Option<String>,
    /// The page's frames when each of `submit_requests` was made.
    pub(super) submit_frames: Vec<Vec<rustkit_js::ScriptFrame>>,
    /// The initiators of the last requests taken: of the last navigation, and of the
    /// last submission (`DomBindings::take_navigation_initiators`).
    pub(super) taken_initiators: (Option<(String, Vec<rustkit_js::ScriptFrame>)>, Option<Vec<rustkit_js::ScriptFrame>>),
    /// Script elements script inserted with a `src` (HTML §4.12.1.1
    /// "prepare the script element"), oldest first: the engine fetches and
    /// runs them (`DomBindings::take_inserted_scripts`).
    pub(super) inserted_scripts: Vec<crate::InsertedScript>,
    /// HTML §4.12.3 template contents: each `<template>`'s content
    /// fragment, by the template's NodeId (see `adopt_template_contents`).
    pub(super) templates: RefCell<HashMap<usize, Rc<Node>>>,
    /// The `<img>` elements (by NodeId) whose `src` or `srcset` script has
    /// written since the engine last took them, in or out of the document
    /// and whether or not the value changed: writing either starts the
    /// image's load over (`DomBindings::take_image_writes`).
    pub(crate) image_writes: RefCell<HashSet<usize>>,
    /// The `<img>` elements whose `src` or `srcset` script wrote and that have not heard `load`,
    /// `error` or the engine's giving up since: the loads that are out (or queued) however many
    /// times the engine has taken `image_writes` since. `window.stop()` lets these go.
    pub(crate) image_loading: RefCell<HashSet<usize>>,
}

pub(crate) type SharedDomHost = Rc<RefCell<DomHost>>;

/// How many elements' inline declarations `DomHost::style_decls` keeps (then it starts again).
const STYLE_DECLS_KEPT: usize = 4096;

/// A node id with this bit set, in the checkedness writes (`DomBindings::take_checked_writes`) and the engine's
/// `checked_states`, is a checkbox's `indeterminate` flag, not its checkedness. Raw NodeIds are small counters.
pub const INDETERMINATE_KEY_BIT: usize = 1 << 62;


impl DomHost {
    /// The inline declarations of element `node` whose `style` attribute is `text`: parsed once per
    /// text, then kept (NATIVE-SETPROPERTY; `inline_style::parse_decls`).
    pub(crate) fn style_decls(&self, node: usize, text: &str) -> Rc<Vec<crate::inline_style::Decl>> {
        let mut cache = self.style_cache.borrow_mut();
        if let Some((kept, decls)) = cache.get(&node) {
            if kept == text {
                return decls.clone();
            }
        }
        let decls = Rc::new(crate::inline_style::parse_decls(text));
        if cache.len() >= STYLE_DECLS_KEPT {
            cache.clear();
        }
        cache.insert(node, (text.to_string(), decls.clone()));
        decls
    }

    /// Keep `decls` as element `node`'s declarations for attribute text `text`, which a native write is
    /// about to write: only a list that reads back from `text` as itself
    /// (`inline_style::reads_back_as_itself`).
    pub(crate) fn keep_style_decls(&self, node: usize, text: &str, decls: Vec<crate::inline_style::Decl>) {
        let mut cache = self.style_cache.borrow_mut();
        if cache.len() >= STYLE_DECLS_KEPT {
            cache.clear();
        }
        cache.insert(node, (text.to_string(), Rc::new(decls)));
    }

    /// Whether `node` is in the bound document's tree (shadow trees included): what a build
    /// of that document styles.
    pub(crate) fn in_bound_document(&self, node: &Rc<Node>) -> bool {
        let mut top = node.clone();
        while let Some(up) = top.parent().or_else(|| top.shadow_host()) {
            top = up;
        }
        self.document.as_ref().is_some_and(|d| Rc::ptr_eq(d.root(), &top))
    }

    /// A new budget for forced layouts: the engine took the task's count,
    /// or published a layout of its own.
    pub(crate) fn renew_forced_budget(&mut self) {
        self.forced_in_task = 0;
        self.forced_ms = 0.0;
        self.forced_declined = false;
    }

    /// The forced layouts since the last call, which starts a new task's
    /// count and budget.
    pub(crate) fn take_forced_layouts(&mut self) -> u64 {
        self.renew_forced_budget();
        self.forced_report = crate::ForcedLayoutReport::default();
        std::mem::take(&mut self.forced_layouts)
    }

    /// `take_forced_layouts`, with the causes and time of the layouts.
    pub(crate) fn take_forced_report(&mut self) -> crate::ForcedLayoutReport {
        let report = std::mem::take(&mut self.forced_report);
        let count = self.take_forced_layouts();
        crate::ForcedLayoutReport { count, ..report }
    }

    pub(crate) fn note_scroll(&mut self, offset: (f32, f32)) {
        self.scroll = offset;
    }

    pub(crate) fn set_hit_tester(&mut self, tester: Option<HitTester>) {
        self.hit_tester = tester;
    }

    pub(crate) fn wants_wheel(&self) -> bool {
        self.wants_wheel.get()
    }

    pub(crate) fn wheel_blocking(&self) -> bool {
        self.wheel_blocking.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn wheel_blocking_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.wheel_blocking.clone()
    }

    /// A wheel handler attribute was written or parsed: something can hear
    /// and cancel the wheel.
    pub(crate) fn note_wheel_handler_attribute(&self, name: &str) {
        if name.eq_ignore_ascii_case("onwheel") || name.eq_ignore_ascii_case("onmousewheel") {
            self.wheel_handler_attribute.set(true);
            self.wants_wheel.set(true);
            self.wheel_blocking.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(crate) fn set_text_rects(&mut self, rects: Option<TextRects>) {
        self.text_rects = rects;
    }

    /// Bind `document`, returning the new generation.
    pub(crate) fn bind(&mut self, document: Rc<Document>) -> u32 {
        // A new document: what can hear the wheel is learned again, from
        // its handler attributes now and its listeners as they come.
        self.wants_wheel.set(false);
        self.wheel_blocking = Default::default();
        self.wheel_handler_attribute.set(false);
        let mut pending = vec![document.root().clone()];
        while let Some(node) = pending.pop() {
            if let NodeType::Element { attributes, .. } = &node.node_type {
                for name in attributes.keys() {
                    self.note_wheel_handler_attribute(name);
                }
            }
            pending.extend(node.children());
        }
        let templates = self.templates.get_mut();
        templates.clear();
        // The page's own document owns itself and every node it has; what
        // is made or moved in later takes its document from there.
        document.root().set_owner(document.root().id.raw());
        adopt_template_contents(&document, document.root(), templates);
        self.document = Some(document);
        self.generation += 1;
        // The engine installs one for the new document with its first layout.
        self.forced_layout = None;
        self.values.clear();
        self.value_writes.clear();
        self.checked_writes.clear();
        self.checked.clear();
        self.submit_requests.clear();
        self.navigation_requests.clear();
        self.stop_requested = false;
        self.parser_stopped = false;
        self.stopped_writes.clear();
        self.navigation_initiators.clear();
        self.navigation_policies.clear();
        self.taken_policy = None;
        self.submit_frames.clear();
        self.taken_initiators = (None, None);
        self.inserted_scripts.clear();
        self.image_writes.get_mut().clear();
        self.image_loading.get_mut().clear();
        self.generation
    }

    /// Record the value the user typed into a control, so script reads it.
    pub(crate) fn sync_value(&mut self, node: usize, value: String) {
        self.values.insert(node, value);
    }

    pub(crate) fn take_value_writes(&mut self) -> Vec<(usize, String)> {
        std::mem::take(&mut self.value_writes)
    }

    pub(crate) fn take_checked_writes(&mut self) -> Vec<(usize, Option<bool>)> {
        std::mem::take(&mut self.checked_writes)
    }

    pub(crate) fn take_submit_requests(&mut self) -> Vec<(usize, Option<usize>)> {
        if !self.submit_requests.is_empty() {
            self.taken_initiators.1 = std::mem::take(&mut self.submit_frames).pop();
        }
        std::mem::take(&mut self.submit_requests)
    }

    /// `window.stop()`: every navigation script asked for and the embedder has not taken (a
    /// `location` write, a submitted form) is dropped, and the engine is told to stop the load.
    pub(crate) fn stop_script_navigations(&mut self) {
        self.navigation_requests.clear();
        self.navigation_initiators.clear();
        self.navigation_policies.clear();
        self.submit_requests.clear();
        self.submit_frames.clear();
        self.stop_requested = true;
        // What was written and has not settled: not only what the engine has yet to take (a
        // `stop()` from a handler or a timer comes turns after the engine took the write).
        let mut writes: HashSet<usize> = self.image_writes.get_mut().drain().collect();
        writes.extend(self.image_loading.get_mut().drain());
        let mut writes: Vec<usize> = writes.into_iter().collect();
        writes.sort_unstable();
        self.stopped_writes.extend(writes);
    }

    pub(crate) fn take_stopped_writes(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.stopped_writes)
    }

    pub(crate) fn mark_parser_stopped(&mut self) {
        self.parser_stopped = true;
    }

    pub(crate) fn parser_stopped(&self) -> bool {
        self.parser_stopped
    }

    pub(crate) fn take_stop_request(&mut self) -> bool {
        std::mem::take(&mut self.stop_requested)
    }

    /// The initiators of the requests the last takes took (see `taken_initiators`).
    pub(crate) fn take_navigation_initiators(
        &mut self,
    ) -> (Option<(String, Vec<rustkit_js::ScriptFrame>)>, Option<Vec<rustkit_js::ScriptFrame>>) {
        std::mem::take(&mut self.taken_initiators)
    }

    pub(crate) fn navigation_requested(&self) -> bool {
        !self.navigation_requests.is_empty()
    }

    pub(crate) fn take_navigation_requests(&mut self) -> Vec<(String, bool)> {
        if !self.navigation_requests.is_empty() {
            self.taken_initiators.0 = std::mem::take(&mut self.navigation_initiators).pop();
            self.taken_policy = std::mem::take(&mut self.navigation_policies).pop().filter(|p| !p.is_empty());
        }
        std::mem::take(&mut self.navigation_requests)
    }

    /// The own referrer policy of the last navigation request taken, once (None: the page's).
    pub(crate) fn take_navigation_referrer_policy(&mut self) -> Option<String> {
        self.taken_policy.take()
    }

    pub(crate) fn take_inserted_scripts(&mut self) -> Vec<crate::InsertedScript> {
        std::mem::take(&mut self.inserted_scripts)
    }

    /// DOM-NODE-TABLE: no detached root is waiting on Rust's hold.
    pub(crate) fn held_roots_empty(&self) -> bool {
        self.held_roots.borrow().is_empty()
    }

    /// DOM-NODE-TABLE: whether the bound document made nodes since the last sweep.
    pub(crate) fn nursery_pending(&self) -> bool {
        self.document.as_ref().is_some_and(|d| d.nursery_pending())
    }

    pub(super) fn document_for(&self, generation: &JsValue) -> Option<&Rc<Document>> {
        match generation {
            JsValue::Number(n) if *n == self.generation as f64 => self.document.as_ref(),
            _ => None,
        }
    }

    /// The NodeId of the node `args[0]` (generation) and `args[1]` name,
    /// if it is in the bound document.
    pub(crate) fn node_of(host: &SharedDomHost, args: &[JsValue]) -> Option<usize> {
        host.borrow().node(args).map(|n| n.id.raw())
    }

    /// The `src` and `srcset` attributes of the bound document's node
    /// `node` as they are now, when it is an `<img>` element.
    pub(crate) fn img_sources(&self, node: usize) -> Option<(Option<String>, Option<String>)> {
        let node = self.document.as_ref()?.get_node(NodeId::new(node))?;
        if !node.tag_name().is_some_and(|tag| tag.eq_ignore_ascii_case("img")) {
            return None;
        }
        Some((node.get_attribute("src").map(str::to_string), node.get_attribute("srcset").map(str::to_string)))
    }

    /// Whether the bound document's media element `node` was made with a `muted`
    /// attribute (rustkit-dom `Document::default_muted`): its `muted` starts true.
    pub(crate) fn default_muted(&self, node: usize) -> bool {
        self.document.as_ref().is_some_and(|d| d.default_muted(NodeId::new(node)))
    }

    /// The `sandbox` attribute of the bound document's node `node`, as it
    /// is now (`None`: no such attribute, or no such node).
    pub(crate) fn frame_sandbox(&self, node: usize) -> Option<String> {
        let node = self.document.as_ref()?.get_node(NodeId::new(node))?;
        node.get_attribute("sandbox").map(str::to_string)
    }

    /// The bound document's iframes that have a `sandbox` attribute, with
    /// its value, by NodeId.
    pub(crate) fn frames_with_sandbox(&self) -> HashMap<usize, String> {
        let mut found = HashMap::new();
        if let Some(document) = &self.document {
            for frame in document.get_elements_by_tag_name("iframe") {
                if let Some(value) = frame.get_attribute("sandbox") {
                    found.insert(frame.id.raw(), value.to_string());
                }
            }
        }
        found
    }

    /// The node named by `args[0]` (generation) and `args[1]` (NodeId).
    pub(super) fn node(&self, args: &[JsValue]) -> Option<Rc<Node>> {
        self.node_at(args, 1)
    }

    /// The node whose NodeId is `args[index]`, in the generation `args[0]`.
    pub(super) fn node_at(&self, args: &[JsValue], index: usize) -> Option<Rc<Node>> {
        let document = self.document_for(args.first()?)?;
        match args.get(index)? {
            JsValue::Number(n) if *n >= 0.0 && n.fract() == 0.0 => {
                document.get_node(NodeId::new(*n as usize))
            }
            _ => None,
        }
    }
}
