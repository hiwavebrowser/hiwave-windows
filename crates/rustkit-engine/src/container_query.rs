//! `@container` size queries (css-contain-3 §6) at style time.
//!
//! A rule inside `@container` applies to an element only where its
//! condition holds for the element's query container: the nearest ancestor
//! with a `container-type` other than `normal` (and the queried
//! `container-name`, when one is given). Chrome answers the query with the
//! container's laid-out size. The cascade here runs before layout, so the
//! walk carries an estimate of each box's content width instead.
//!
//! The estimate is an allowlist (#782 HOLD 3): a width is known only when
//! the container and every ancestor up to the root are plain in-flow
//! blocks, each with an auto width (its parent's width less its margins,
//! borders and padding) or a length or percentage of its parent's width.
//! A plain block here is `display: block` (which includes `list-item` and
//! `flow-root`), horizontal-tb, not floated or absolutely positioned, not a
//! `-webkit-box`, not a form control, replaced element or `dialog`, with no
//! sizing keyword (`min-content`, `fit-content`, ...) in `width`,
//! `min-width` or `max-width`, no `aspect-ratio` on an auto width, and not
//! a child of a multi-column box. After a float anywhere earlier in the
//! same formatting context (#782 HOLD 4: however tall its ancestors are,
//! since only layout knows where it ends), an auto-width box that starts a
//! formatting context is narrowed by it, and so is one the walk cannot see
//! (`flow-root`, `contain`, `overflow-y`), so any width, `min-width` or
//! `max-width` there other than a length is unknown too. A float counts
//! whether it is an element or a floated `::before`, `::after` or
//! `::first-letter`, and inside an inline box or `display: contents`
//! element, which never start a context (#782 HOLD 5). An absolute or
//! fixed `border-box` container with percentage padding is unknown: the
//! padding resolves against its containing block, not its parent.
//!
//! Everything else is unknown, and a query on an unknown container does not
//! hold, which is how the engine treated every `@container` rule before:
//! flex, grid and table descendants, inline and `display: contents`
//! containers, floats, absolute boxes, vertical writing modes. Some of
//! those have a width Chrome knows (a `flex: none` item, a table with a
//! fixed width); they stay false rather than risk a guess wider than the
//! laid-out box.
//!
//! CQ1: a view's layout measures every size container's content box, and
//! the next build answers with that (`MeasuredContainers`); the engine lays
//! out again while those sizes move (`LayoutCtx::lay_out_document`), so a
//! flex or grid item, which the estimate cannot see, is answered with its
//! laid-out size, and a resize is answered again. A measurement is used
//! only where the engine's layout is known to agree with Chrome's
//! (`layout_trusted`); elsewhere the fail-safe above still holds. A
//! container sized by its contents is measured too: rustkit-layout applies
//! inline-size containment to its intrinsic widths (CQ2), as Chrome does.
//! Only the inline size moves a layout again: an `inline-size` container's
//! height is not recorded. A chain of more than two nested
//! containers, each sized by the answer of the one outside it, does not
//! settle in one layout: the pass cap returns, the next relayout goes on
//! from the stored sizes, and the cap is counted
//! (`ViewLayout::container_unsettled`).
//!
//! CQ-UNITS: container query length units (`cqw` .. `cqmax`, §8.1) are
//! px at computed-value time, as in Chrome: while the walk runs, rustkit-css
//! asks `cq_axis_size` for the element's query container on the unit's
//! axis. That is the nearest size container (any, trusted or not: the
//! units have no fail-safe answer to fall back on) with its size from the
//! last layout, or the estimate before one has measured it, and the small
//! viewport where there is no container. Every container asked is measured
//! by the next layout and any move of it builds again (`fragile`).
//!
//! Not covered: style queries.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use rustkit_css::{
    BoxSizing, ComputedStyle, ContainerType, Display, Float, Length, Overflow, Position,
    WritingMode,
};

/// A query container, as an `@container` condition sees it.
#[derive(Debug, Clone)]
struct Container {
    names: Vec<String>,
    /// Content-box inline size, CSS px.
    inline: f32,
    /// Content-box block size; `None` unless `container-type: size` with a
    /// definite height.
    block: Option<f32>,
    /// Computed font size, CSS px: what `em` in its conditions is.
    em: f32,
}

/// One element of the walk.
#[derive(Debug, Clone)]
struct Frame {
    /// Content-box width estimate of the element; `None` when unknown.
    width: Option<f32>,
    /// The element is a size container; `None` when it is not one, or when
    /// its size is unknown (`Some(None)` keeps the name so a named query
    /// still stops there and fails rather than reaching further out).
    container: Option<Option<Container>>,
    /// Names of an element that is a container of unknown size.
    unknown_names: Vec<String>,
    /// The element starts a block formatting context, which floats inside
    /// it do not leave.
    new_context: bool,
    /// A float has been entered in this box's formatting context, here or
    /// in an earlier descendant that does not start its own.
    floats: bool,
    /// CQ1: the engine's laid-out width of this box can stand in for
    /// Chrome's (`layout_trusted`), so a measured container here answers
    /// with it.
    trusted: bool,
    /// CQ3: the element's node when this build may answer its queries with
    /// a measurement (a size container in a trusted frame).
    measurable: Option<usize>,
    /// Computed font size, CSS px (a measurable container's `em`).
    em: f32,
    /// `container-type: size`.
    is_size: bool,
    /// CQ-UNITS: the element is a size container a `cq*` unit below it
    /// resolves against.
    cq: Option<CqBox>,
}

/// CQ-UNITS: a size container as container query units see it.
#[derive(Debug, Clone, Copy)]
struct CqBox {
    node: Option<usize>,
    /// Content-box width: the last layout's, else the estimate.
    inline: Option<f32>,
    /// Content-box height of a `container-type: size` box (`None` for an
    /// `inline-size` one, which a block-axis unit passes over).
    block: Option<Option<f32>>,
}

/// The content-box size of each size container in a view's last layout,
/// keyed by raw DOM node id: (inline size, block size). CQ1: the build
/// answers a query on one of these with its laid-out size, which is what
/// Chrome answers with, instead of the style-time estimate.
pub(crate) type MeasuredContainers = HashMap<usize, (f32, f32)>;

#[derive(Debug, Default)]
struct State {
    viewport: (f32, f32),
    /// Laid-out container sizes from the view's previous layout.
    measured: MeasuredContainers,
    /// The size containers this build met in a trusted frame: the only
    /// ones whose measurements it can use (#1070 R1 LOW: the others are
    /// left out of the measurements and the memo fingerprint).
    trusted: HashSet<usize>,
    /// CQ3: what this build asked of each measurable container, and the
    /// measurable containers an estimated answer was derived under.
    asked: HashMap<usize, Vec<Asked>>,
    fragile: HashSet<usize>,
    /// CQ-UNITS: the containers a `cq*` unit was resolved against.
    cq_nodes: HashSet<usize>,
    /// This build replays memoized styles (`note_replaying`).
    replaying: bool,
    /// The root element's font size, CSS px (`rem`); set by the first
    /// element entered.
    root_em: Option<f32>,
    frames: Vec<Frame>,
    /// Some rule floats a `::first-letter` (see `first_letter_floats`).
    first_letter_floats: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Active for one box-tree build; restores the previous state on drop.
pub(crate) struct DocumentScope {
    previous: Option<State>,
    previous_resolver: Option<rustkit_css::CqResolver>,
}

impl DocumentScope {
    /// Installs the walk's state when there is a viewport and some rule
    /// carries a container condition; otherwise every such rule stays out.
    /// `first_letter_floats`: some rule floats a `::first-letter`.
    pub(crate) fn install(
        viewport: Option<(f32, f32)>,
        any_container_rule: bool,
        first_letter_floats: bool,
        measured: MeasuredContainers,
    ) -> Self {
        let state = viewport.filter(|_| any_container_rule).map(|(w, h)| State {
            viewport: (w, h),
            measured,
            trusted: HashSet::new(),
            asked: HashMap::new(),
            fragile: HashSet::new(),
            cq_nodes: HashSet::new(),
            replaying: false,
            root_em: None,
            first_letter_floats,
            frames: vec![Frame {
                width: Some(w),
                container: None,
                unknown_names: Vec::new(),
                new_context: true,
                floats: false,
                trusted: true,
                measurable: None,
                em: 16.0,
                is_size: false,
                cq: None,
            }],
        });
        // CQ-UNITS: `cq*` lengths parsed while the walk runs ask it.
        let resolver = state.is_some().then_some(cq_axis_size as rustkit_css::CqResolver);
        Self {
            previous: STATE.with(|s| std::mem::replace(&mut *s.borrow_mut(), state)),
            previous_resolver: rustkit_css::set_cq_resolver(resolver),
        }
    }
}

impl Drop for DocumentScope {
    fn drop(&mut self) {
        rustkit_css::set_cq_resolver(self.previous_resolver.take());
        let previous = self.previous.take();
        let finished = STATE.with(|s| std::mem::replace(&mut *s.borrow_mut(), previous));
        if let Some(state) = finished {
            LAST_TRUSTED.with(|t| {
                *t.borrow_mut() = Some(BuildFacts {
                    trusted: state.trusted,
                    asked: state.asked,
                    fragile: state.fragile,
                    cq_nodes: state.cq_nodes,
                    rem: state.root_em.unwrap_or(16.0),
                    viewport: state.viewport,
                    replayed: state.replaying,
                })
            });
        }
    }
}

thread_local! {
    /// The trusted size containers of the last build that ran the walk
    /// (`take_build_facts`).
    static LAST_TRUSTED: RefCell<Option<BuildFacts>> = const { RefCell::new(None) };
}

/// Tells the walk whether the build in progress replays memoized styles,
/// so that its record is merged into the recording build's
/// (`BuildFacts::absorb`).
pub(crate) fn note_replaying(replaying: bool) {
    STATE.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.replaying = replaying;
        }
    });
}

/// What the last build's walk on this thread left (`BuildFacts`), or `None`
/// when no build has run the walk since the last call (a build that took a
/// kept tree, or a page without `@container` rules).
pub(crate) fn take_build_facts() -> Option<BuildFacts> {
    LAST_TRUSTED.with(|t| t.borrow_mut().take())
}

/// One condition a build asked of a measurable container, and its answer.
#[derive(Debug, Clone)]
struct Asked {
    condition: String,
    em: f32,
    is_size: bool,
    answer: bool,
}

/// What a build's walk leaves for `LayoutCtx::lay_out_document`: which
/// containers its layout may measure, and what the build asked of them, so
/// that a measurement which changes no answer costs no second build (CQ3).
#[derive(Debug, Default)]
pub(crate) struct BuildFacts {
    /// The size containers met in a trusted frame.
    pub(crate) trusted: HashSet<usize>,
    asked: HashMap<usize, Vec<Asked>>,
    /// Measurable containers with an estimate-answered container under
    /// them: the estimate starts from their size, so any move of theirs may
    /// change an answer this record cannot re-check.
    fragile: HashSet<usize>,
    /// CQ-UNITS: containers a `cq*` unit was resolved against; measured by
    /// the layout like the trusted ones (`measured_nodes`).
    cq_nodes: HashSet<usize>,
    rem: f32,
    viewport: (f32, f32),
    /// The build replayed memoized styles: it asked only where the memo
    /// missed, so its record is partial.
    replayed: bool,
}

impl BuildFacts {
    /// The build these facts came from replayed memoized styles.
    pub(crate) fn replayed(&self) -> bool {
        self.replayed
    }

    /// Take a later build's facts. A recording build asked everything its
    /// styles depend on: its record replaces the old one. A build that
    /// replayed memoized styles asked only where the memo missed (often
    /// nothing): what the recording build asked still describes the styles
    /// it replayed, so the two records are merged. A record that is too
    /// large can only cost a re-pass, never skip a needed one.
    pub(crate) fn absorb(&mut self, later: BuildFacts) {
        if !later.replayed {
            *self = later;
            return;
        }
        self.trusted = later.trusted;
        self.fragile.extend(later.fragile);
        self.cq_nodes.extend(later.cq_nodes);
        for (node, asked) in later.asked {
            let kept = self.asked.entry(node).or_default();
            for a in asked {
                if !kept.iter().any(|k| k.condition == a.condition) {
                    kept.push(a);
                }
            }
        }
    }

    /// The containers the layout measures for the next build: the trusted
    /// size containers and those a `cq*` unit was resolved against.
    pub(crate) fn measured_nodes(&self) -> HashSet<usize> {
        self.trusted.union(&self.cq_nodes).copied().collect()
    }

    /// Whether the build would answer some query differently with `sizes`
    /// than it did with `used` (the sizes it was given).
    pub(crate) fn answers_change(
        &self,
        used: &MeasuredContainers,
        sizes: &MeasuredContainers,
    ) -> bool {
        let differs = |a: Option<&(f32, f32)>, b: Option<&(f32, f32)>| match (a, b) {
            (Some(a), Some(b)) => (a.0 - b.0).abs() > 0.01 || (a.1 - b.1).abs() > 0.01,
            (None, None) => false,
            _ => true,
        };
        let moved = |node: &usize| differs(used.get(node), sizes.get(node));
        if self.fragile.iter().any(moved) {
            return true;
        }
        self.asked
            .iter()
            .filter(|(node, _)| moved(node))
            .any(|(node, asked)| {
                asked.iter().any(|a| {
                    let now = sizes.get(node).is_some_and(|&(inline, block)| {
                        rustkit_css::media::container_condition_matches(
                            &a.condition,
                            inline,
                            a.is_size.then_some(block),
                            rustkit_css::media::ContainerUnits {
                                em: a.em,
                                rem: self.rem,
                                vw: self.viewport.0,
                                vh: self.viewport.1,
                            },
                        )
                    });
                    now != a.answer
                })
            })
    }
}

/// An element's frame; popped on drop. Its descendants (and its own
/// `::before`/`::after`) query through it.
pub(crate) struct ElementScope {
    pushed: bool,
}

impl ElementScope {
    pub(crate) fn enter(
        style: &ComputedStyle,
        parent: Option<&ComputedStyle>,
        tag: Option<&str>,
        node: Option<usize>,
    ) -> Self {
        let pushed = STATE.with(|s| {
            let mut s = s.borrow_mut();
            let Some(state) = s.as_mut() else {
                return false;
            };
            state.root_em.get_or_insert_with(|| font_px(style));
            let parent_width = state.frames.last().and_then(|f| f.width);
            // An earlier float in the same formatting context may sit beside
            // this box; one that starts a new context is then narrowed by
            // it, which only layout knows. (`clear` is not modelled.)
            let mut float_seen = false;
            for f in state.frames.iter().rev() {
                float_seen |= f.floats;
                if float_seen || f.new_context {
                    break;
                }
            }
            let mut frame = frame_for(style, parent, tag, parent_width, state.viewport, float_seen);
            frame.trusted = state.frames.last().is_some_and(|f| f.trusted)
                && layout_trusted(style, parent, tag, float_seen);
            // CQ1: a container the last layout measured is answered with its
            // laid-out content box, as Chrome answers (css-contain-3 §6.1),
            // wherever it sits: a flex or grid item, a float, a box after a
            // float. Its descendants' estimates start from it too.
            if let (Some(n), true) = (node, frame.trusted && style.has_inline_size_containment()) {
                state.trusted.insert(n);
                frame.measurable = Some(n);
            }
            if let Some(&(inline, block)) = node.and_then(|n| state.measured.get(&n)) {
                if frame.trusted && style.has_inline_size_containment() {
                    frame.width = Some(inline);
                    frame.container = Some(Some(Container {
                        names: style.container_name.clone(),
                        inline,
                        block: (style.container_type == ContainerType::Size).then_some(block),
                        em: font_px(style),
                    }));
                }
            }
            // A float overhangs a wrapper (block or inline) that does not
            // start a formatting context, so it still narrows a later box
            // there: record it up to the context's root. Whether it ends
            // inside a definite-height ancestor depends on where layout puts
            // it (text, padding, `::before`, `max-height`, negative margins
            // all move it), so there is no exception for that (#782 HOLD 4).
            // CQ-UNITS: any size container, with its last laid-out size
            // whatever the frame's trust, else the walk's estimate.
            if style.has_inline_size_containment() {
                let measured = node.and_then(|n| state.measured.get(&n).copied());
                let estimate = frame.container.as_ref().and_then(|c| c.as_ref());
                frame.cq = Some(CqBox {
                    node,
                    inline: measured.map(|m| m.0).or(estimate.map(|c| c.inline)),
                    block: (style.container_type == ContainerType::Size).then(|| {
                        measured
                            .map(|m| m.1)
                            .or_else(|| definite_height(style, state.viewport))
                    }),
                });
            }
            if style.float != Float::None && style.display != Display::None {
                mark_float(&mut state.frames);
            }
            state.frames.push(frame);
            true
        });
        Self { pushed }
    }
}

/// Records a float in the innermost frame's formatting context, up to the
/// context's root.
fn mark_float(frames: &mut [Frame]) {
    for f in frames.iter_mut().rev() {
        f.floats = true;
        if f.new_context {
            break;
        }
    }
}

/// Whether the walk is running (a viewport and some `@container` rule), so
/// that callers can skip work done only for it.
pub(crate) fn active() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// Whether a sibling built now, before the element whose frame comes next,
/// can still change what the walk answers under that element: the walk is
/// running and no float is on record yet in the innermost frame's
/// formatting context. A float only ever sets `floats` from the innermost
/// frame up to its context's root, and every later frame below it asks
/// that same chain, so once one is there another changes nothing.
pub(crate) fn earlier_siblings_matter() -> bool {
    STATE.with(|s| {
        s.borrow().as_ref().is_some_and(|state| {
            for f in state.frames.iter().rev() {
                if f.floats {
                    return false;
                }
                if f.new_context {
                    break;
                }
            }
            true
        })
    })
}

/// The walk is running and some rule floats a `::first-letter`, so an
/// element's `::first-letter` rules are worth matching for it.
pub(crate) fn wants_first_letter() -> bool {
    STATE.with(|s| s.borrow().as_ref().is_some_and(|st| st.first_letter_floats))
}

/// A rule that may float a `::first-letter` (or `:first-letter`): one of
/// its members names it and it declares a `float` other than `none`.
pub(crate) fn floats_first_letter(rule: &rustkit_css::Rule) -> bool {
    rule.selector.contains(":first-letter")
        && rule.declarations.iter().any(|d| {
            d.property == "float"
                && matches!(&d.value, rustkit_css::PropertyValue::Specified(v)
                    if !v.trim().eq_ignore_ascii_case("none"))
        })
}

/// A matched `::first-letter` rule floats the element's first letter: it is
/// recorded like a floated `::before` (#782 HOLD 5, q6). The engine does
/// not lay out `::first-letter`; whether the element has a first letter at
/// all is not checked (a false float only makes more widths unknown).
pub(crate) fn note_first_letter_float() {
    STATE.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            mark_float(&mut state.frames);
        }
    });
}

/// A floated pseudo-element of the element whose frame is innermost
/// (#782 HOLD 5, q4-q6): `::before`, `::after` and `::first-letter` push no
/// frame, so their `float` is recorded here, from the element's own frame
/// up to its context's root, as an element child's would be. For `::before`
/// (and `::first-letter`, treated alike) this narrows the element's later
/// children; for `::after`, called after them, the element's later
/// siblings when the element does not start its own context.
pub(crate) fn note_pseudo(style: &ComputedStyle) {
    if style.float == Float::None || style.display == Display::None {
        return;
    }
    STATE.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            mark_float(&mut state.frames);
        }
    });
}

impl Drop for ElementScope {
    fn drop(&mut self) {
        if self.pushed {
            STATE.with(|s| {
                if let Some(state) = s.borrow_mut().as_mut() {
                    state.frames.pop();
                }
            });
        }
    }
}

/// Whether a rule whose `@container` preludes (outermost first) are
/// `preludes` applies to the element now being styled.
pub(crate) fn applies(preludes: &[String]) -> bool {
    if preludes.is_empty() {
        return true;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(state) = s.as_mut() else {
            return false;
        };
        // Every prelude is asked (no short circuit), so each is on record.
        preludes
            .iter()
            .fold(true, |all, p| prelude_holds(p, state) && all)
    })
}

fn prelude_holds(prelude: &str, state: &mut State) -> bool {
    let frames = &state.frames;
    let prelude = prelude.trim();
    // `<container-name>? <container-query>`: a leading word that is not
    // `not` and not a function (`foo(` is a function token, so
    // `foo(width > 1px)` has no name and is a general-enclosed condition,
    // as in Chromium) is the name.
    let (name, condition) = match prelude.split_once(char::is_whitespace) {
        Some((first, rest)) if !first.eq_ignore_ascii_case("not") && !first.contains('(') => {
            (Some(first), rest.trim())
        }
        _ => (None, prelude),
    };
    for (at, frame) in frames.iter().enumerate().rev() {
        let names: &[String] = match &frame.container {
            Some(Some(c)) => &c.names,
            Some(None) => &frame.unknown_names,
            None => continue,
        };
        if name.is_some_and(|n| !names.iter().any(|m| m == n)) {
            continue;
        }
        let answer = match &frame.container {
            Some(Some(c)) => {
                let units = rustkit_css::media::ContainerUnits {
                    em: c.em,
                    rem: state.root_em.unwrap_or(16.0),
                    vw: state.viewport.0,
                    vh: state.viewport.1,
                };
                rustkit_css::media::container_condition_matches(condition, c.inline, c.block, units)
            }
            _ => false,
        };
        // CQ3: on record, so that the layout's measurements can be checked
        // against what was answered here.
        match frame.measurable {
            Some(node) => {
                let asked = state.asked.entry(node).or_default();
                if !asked.iter().any(|a| a.condition == condition) {
                    asked.push(Asked {
                        condition: condition.to_string(),
                        em: frame.em,
                        is_size: frame.is_size,
                        answer,
                    });
                }
            }
            // An estimate (or an unknown) answered: it starts from the
            // measurable containers above it.
            None => state
                .fragile
                .extend(frames[..at].iter().filter_map(|f| f.measurable)),
        }
        return answer;
    }
    false
}

fn frame_for(
    style: &ComputedStyle,
    parent: Option<&ComputedStyle>,
    tag: Option<&str>,
    parent_width: Option<f32>,
    viewport: (f32, f32),
    float_seen: bool,
) -> Frame {
    let width = content_width(style, parent, tag, parent_width, viewport, float_seen);
    let container = match style.container_type {
        ContainerType::Normal => None,
        // An unknown width (every box that is not a plain block, among
        // them inline and `display: contents` ones) keeps the names, so a
        // named query stops here and fails.
        kind => Some(width.map(|inline| Container {
            names: style.container_name.clone(),
            inline,
            block: match kind {
                ContainerType::Size => definite_height(style, viewport),
                _ => None,
            },
            em: font_px(style),
        })),
    };
    Frame {
        width,
        container,
        unknown_names: style.container_name.clone(),
        new_context: starts_context(style),
        floats: false,
        trusted: false,
        measurable: None,
        em: font_px(style),
        is_size: style.container_type == ContainerType::Size,
        cq: None,
    }
}

/// CQ-UNITS (`rustkit_css::CqResolver`): the content-box size on `axis` of
/// the query container of the element being styled, the nearest size
/// container above it with containment on that axis (an `inline-size` one
/// has none on the block axis); the small viewport's when there is none.
/// A container whose size neither the last layout nor the estimate knows
/// answers with the viewport's for now: it is on record, so the layout
/// measures it and the next build answers with that. `None` when the walk
/// is not running.
fn cq_axis_size(axis: rustkit_css::CqAxis) -> Option<f32> {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let state = s.as_mut()?;
        let viewport = match axis {
            rustkit_css::CqAxis::Width => state.viewport.0,
            rustkit_css::CqAxis::Height => state.viewport.1,
        };
        let found = state.frames.iter().rev().find_map(|f| {
            let cq = f.cq?;
            match axis {
                rustkit_css::CqAxis::Width => Some((cq.node, cq.inline)),
                rustkit_css::CqAxis::Height => cq.block.map(|b| (cq.node, b)),
            }
        });
        let Some((node, size)) = found else {
            return Some(viewport);
        };
        if let Some(node) = node {
            state.cq_nodes.insert(node);
            state.fragile.insert(node);
        }
        Some(size.unwrap_or(viewport))
    })
}

/// The box starts a block formatting context that floats do not leave (a
/// subset; missing some only makes more widths unknown). `overflow` and
/// `container-type` do that only for a block-level or atomic box: on a
/// non-atomic inline box or a `display: contents` element a float inside
/// still belongs to the outer context (#782 HOLD 5, q1-q3). Floats and
/// absolute boxes are blockified, so they always do. The other displays
/// that are not block-level count too, rightly (#782 follow-up, Chromium
/// 148 on docs/diagnostics/2026-10-27/css_container_query_nits.html
/// k4-k9): in `ruby` and `ruby-text` (which keep the element's previous
/// display here) a float is inlinified and never floats, and in a table
/// row or group an anonymous cell holds it, so none of them lets a float
/// out. Without `overflow` they do not count, which is the safe side.
fn starts_context(style: &ComputedStyle) -> bool {
    let boxed = style.display != Display::Inline && !style.display_contents_declared;
    out_of_flow(style)
        || (boxed
            && (style.container_type != ContainerType::Normal
                || !matches!(style.overflow_x, Overflow::Visible | Overflow::Clip)))
}

fn font_px(style: &ComputedStyle) -> f32 {
    match style.font_size {
        Length::Px(px) => px,
        _ => 16.0,
    }
}

/// A length that does not need layout to resolve; percentages resolve
/// against `basis`, and fail without one.
fn resolve(len: &Length, style: &ComputedStyle, basis: Option<f32>, vp: (f32, f32)) -> Option<f32> {
    let needs_basis = |l: &Length| matches!(l, Length::Percent(_));
    match len {
        Length::Auto | Length::FitContent => None,
        Length::Calc(..) | Length::Min(..) | Length::Max(..) | Length::Clamp(..) => {
            // Mixed math may hold a percentage; resolve against the basis,
            // or not at all when there is none.
            let b = basis?;
            Some(len.to_px_with_viewport(font_px(style), 16.0, b, vp.0, vp.1))
        }
        l if needs_basis(l) => {
            Some(l.to_px_with_viewport(font_px(style), 16.0, basis?, vp.0, vp.1))
        }
        l => Some(l.to_px_with_viewport(font_px(style), 16.0, 0.0, vp.0, vp.1)),
    }
}

fn horizontal_extras(style: &ComputedStyle, basis: Option<f32>, vp: (f32, f32)) -> Option<f32> {
    let border = |w: &Length, s: rustkit_css::BorderStyle| match s {
        rustkit_css::BorderStyle::None => Some(0.0),
        _ => resolve(w, style, None, vp).or(Some(0.0)),
    };
    Some(
        resolve(&style.padding_left, style, basis, vp)?
            + resolve(&style.padding_right, style, basis, vp)?
            + border(&style.border_left_width, style.border_left_style)?
            + border(&style.border_right_width, style.border_right_style)?,
    )
}

/// Shrink-to-fit form controls and replaced elements: their width is not
/// the parent's even with `display: block`.
const NOT_PLAIN_TAGS: &[&str] = &[
    "button", "input", "select", "textarea", "fieldset", "legend", "meter", "progress", "img",
    "video", "audio", "canvas", "iframe", "embed", "object", "svg", "math",
    // Chromium's UA sheet makes an open dialog absolute and `fit-content`.
    "dialog",
];

/// Floated or absolutely positioned: out of flow, so the block rules give
/// an auto or percentage width no meaning here, but a length is exact.
fn out_of_flow(style: &ComputedStyle) -> bool {
    style.float != Float::None || matches!(style.position, Position::Absolute | Position::Fixed)
}

/// A length with no percentage in it (`px`, `em`, `vw`, ...).
fn absolute_length(len: &Length) -> bool {
    !matches!(
        len,
        Length::Auto
            | Length::FitContent
            | Length::Percent(_)
            | Length::Calc(..)
            | Length::Min(..)
            | Length::Max(..)
            | Length::Clamp(..)
    )
}

/// CQ1: whether the engine's laid-out width of this box (given trusted
/// ancestors) is Chrome's, so that a measured container answers with it.
/// Flex and grid items are; what #782's fail-safe
/// list knows the engine still lays out differently is not, with
/// everything under it: a box beside an earlier float (a context it starts
/// is not narrowed by the float here), an absolute or fixed box
/// (percentages and padding against the containing block), a vertical
/// writing mode (the inline size is the height), a form control, replaced
/// element or `dialog` (Chrome shrinks a `display: block` button), a
/// `-webkit-box`, and a child of a multi-column box. A float and its
/// contents are trusted (CQ3): its shrink-to-fit width, a size container's
/// contained one among them, matches Chrome on the twelve float shapes in
/// `css_container_query_in_float.html`.
fn layout_trusted(
    style: &ComputedStyle,
    parent: Option<&ComputedStyle>,
    tag: Option<&str>,
    float_seen: bool,
) -> bool {
    !float_seen
        && !matches!(style.position, Position::Absolute | Position::Fixed)
        && style.writing_mode == WritingMode::HorizontalTb
        && !style.writing_mode_declared
        && style.webkit_box.is_none()
        && !tag.is_some_and(|t| NOT_PLAIN_TAGS.iter().any(|n| t.eq_ignore_ascii_case(n)))
        && !parent.is_some_and(|p| p.column_count.is_some() || p.columns_declared)
}

/// A box whose width follows from its parent's by the block rules alone,
/// or (out of flow) from its own length `width`.
fn plain_block(style: &ComputedStyle, tag: Option<&str>) -> bool {
    style.display == Display::Block
        && style.webkit_box.is_none()
        && !style.display_contents_declared
        && (!out_of_flow(style)
            || (absolute_length(&style.width)
                && [&style.min_width, &style.max_width]
                    .iter()
                    .all(|l| matches!(l, Length::Auto) || absolute_length(l))))
        && style.writing_mode == WritingMode::HorizontalTb
        && !style.writing_mode_declared
        && style.width_keywords == 0
        // An auto width with a definite height follows the height.
        && (style.aspect_ratio.is_none() || !matches!(style.width, Length::Auto))
        && ![&style.width, &style.min_width, &style.max_width]
            .iter()
            .any(|l| matches!(l, Length::FitContent))
        && !tag.is_some_and(|t| NOT_PLAIN_TAGS.iter().any(|n| t.eq_ignore_ascii_case(n)))
}

/// Records a `width` / `min-width` / `max-width` declaration for the walk:
/// `bit` is set while the winning value is one `Length` cannot carry (the
/// content keywords in any case or with a `-webkit-` prefix), and cleared
/// by one it can (or `none`).
pub(crate) fn note_width_value(style: &mut ComputedStyle, bit: u8, parsed: bool, value: &str) {
    if parsed || value.trim().eq_ignore_ascii_case("none") {
        style.width_keywords &= !bit;
    } else {
        style.width_keywords |= bit;
    }
    if bit == 1 {
        // `width` only: which keyword it was (CB3c). A later length or `auto` clears it.
        let keyword = value.trim().to_ascii_lowercase();
        style.width_max_content = !parsed
            && matches!(
                keyword.as_str(),
                "max-content" | "-webkit-max-content" | "-moz-max-content"
            );
        style.width_min_content = !parsed
            && matches!(
                keyword.as_str(),
                "min-content" | "-webkit-min-content" | "-moz-min-content"
            );
    }
}

fn content_width(
    style: &ComputedStyle,
    parent: Option<&ComputedStyle>,
    tag: Option<&str>,
    parent_width: Option<f32>,
    vp: (f32, f32),
    float_seen: bool,
) -> Option<f32> {
    // Unknown below any box that is not a plain block (the parent's width
    // is then `None`), and in a multi-column box, whose children sit in
    // columns multicol layout sizes (`columns`/`column-width` are not
    // parsed yet but still make one).
    let parent_width = parent_width?;
    if !plain_block(style, tag)
        || parent.is_some_and(|p| p.column_count.is_some() || p.columns_declared)
    {
        return None;
    }
    // Beside an earlier float, a box starting a context the walk does not
    // see (`flow-root`, `contain`, `overflow-y` alone) is narrower than its
    // parent, so a percentage of it is unknown (#782 HOLD 4).
    if float_seen
        && [&style.width, &style.min_width, &style.max_width]
            .iter()
            .any(|l| !matches!(l, Length::Auto) && !absolute_length(l))
    {
        return None;
    }
    // An absolute or fixed box's percentage padding resolves against its
    // containing block, which only layout knows, not against the parent:
    // with `border-box` its content width is then unknown (#782 HOLD 5, q7).
    // A float's containing block is its parent, so it is fine.
    if matches!(style.position, Position::Absolute | Position::Fixed)
        && style.box_sizing == BoxSizing::BorderBox
        && [&style.padding_left, &style.padding_right]
            .iter()
            .any(|l| !absolute_length(l))
    {
        return None;
    }
    let basis = Some(parent_width);
    let extras = horizontal_extras(style, basis, vp)?;
    let to_content = |border_box_or_content: f32| match style.box_sizing {
        BoxSizing::BorderBox => (border_box_or_content - extras).max(0.0),
        BoxSizing::ContentBox => border_box_or_content.max(0.0),
    };
    let width = match &style.width {
        // An earlier float in the same formatting context narrows a box
        // that starts its own; only layout knows by how much.
        Length::Auto if float_seen && starts_context(style) => return None,
        Length::Auto => {
            let margins = resolve(&style.margin_left, style, basis, vp).unwrap_or(0.0)
                + resolve(&style.margin_right, style, basis, vp).unwrap_or(0.0);
            (parent_width - margins - extras).max(0.0)
        }
        l => to_content(resolve(l, style, basis, vp)?),
    };
    // min-width wins over max-width (CSS 2.1 §10.4). A limit that does not
    // resolve here makes the width unknown rather than unlimited.
    let limit = |len: &Length| match len {
        Length::Auto => Some(None),
        l => resolve(l, style, basis, vp).map(|v| Some(to_content(v))),
    };
    let max = limit(&style.max_width)?;
    let min = limit(&style.min_width)?;
    let width = max.map_or(width, |m| width.min(m));
    Some(min.map_or(width, |m| width.max(m)))
}

/// A size container's content-box height when its style alone gives it:
/// `height` clamped by `max-height` and `min-height` (min wins, CSS 2.1
/// §10.7; #782 R2). A percentage, or a limit or border-box padding that
/// does not resolve here, makes it unknown.
fn definite_height(style: &ComputedStyle, vp: (f32, f32)) -> Option<f32> {
    let extras = match style.box_sizing {
        BoxSizing::BorderBox => {
            let border = |w: &Length, s: rustkit_css::BorderStyle| match s {
                rustkit_css::BorderStyle::None => Some(0.0),
                _ => resolve(w, style, None, vp).or(Some(0.0)),
            };
            resolve(&style.padding_top, style, None, vp)?
                + resolve(&style.padding_bottom, style, None, vp)?
                + border(&style.border_top_width, style.border_top_style)?
                + border(&style.border_bottom_width, style.border_bottom_style)?
        }
        BoxSizing::ContentBox => 0.0,
    };
    let to_content = |v: f32| (v - extras).max(0.0);
    let height = to_content(resolve(&style.height, style, None, vp)?);
    let limit = |len: &Length| match len {
        Length::Auto => Some(None),
        l => resolve(l, style, None, vp).map(|v| Some(to_content(v))),
    };
    let max = limit(&style.max_height)?;
    let min = limit(&style.min_height)?;
    let height = max.map_or(height, |m| height.min(m));
    Some(min.map_or(height, |m| height.max(m)))
}

#[cfg(test)]
mod build_facts_tests {
    use super::*;

    fn facts(node: usize, condition: &str, answer: bool, replayed: bool) -> BuildFacts {
        BuildFacts {
            trusted: HashSet::from([node]),
            asked: HashMap::from([(
                node,
                vec![Asked {
                    condition: condition.to_string(),
                    em: 16.0,
                    is_size: false,
                    answer,
                }],
            )]),
            fragile: HashSet::new(),
            cq_nodes: HashSet::new(),
            rem: 16.0,
            viewport: (800.0, 600.0),
            replayed,
        }
    }

    /// #1081 R1 MED: a build that replays memoized styles asks only where
    /// the memo misses, so its record is partial. Replacing the recording
    /// build's record with it forgot `(min-width: 500px)`, and a later
    /// move across 500 was taken for a move that changes no answer.
    #[test]
    fn a_replayed_builds_partial_record_is_merged_not_swapped_in() {
        let mut kept = facts(7, "(min-width: 500px)", false, false);
        kept.absorb(facts(7, "(min-width: 100px)", true, true));
        let used = MeasuredContainers::from([(7, (400.0, 0.0))]);
        let wider = MeasuredContainers::from([(7, (600.0, 0.0))]);
        assert!(
            kept.answers_change(&used, &wider),
            "400 -> 600 crosses the recorded (min-width: 500px)"
        );
        // A recording build's record replaces the old one.
        let mut swapped = facts(7, "(min-width: 500px)", false, false);
        swapped.absorb(facts(7, "(min-width: 100px)", true, false));
        assert!(
            !swapped.answers_change(&used, &wider),
            "only (min-width: 100px) is on record"
        );
    }
}
