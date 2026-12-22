use super::*;

/// Everything a memoized cascade depends on besides the DOM and the sheets.
/// Neither of those can change between the two builds a memo spans: it is
/// armed only inside `load_subresources`, after the sheets are assigned and
/// before any script runs, and it is gone when that returns.
///
/// Retained styles (TREE-REUSE) keep a memo across script writes, so any
/// input a cascade reads that a script write does not record must be here,
/// or must reach the build only through a relayout script did not ask for
/// (which starts the styles over). Not here today, because none can change:
/// - `:target`: the matcher answers it false (`pseudo_class_is_static_false`).
///   When it is implemented, the target element (a hash change records no DOM
///   write) belongs in this key.
/// - `prefers-color-scheme`: the media evaluator answers `light` always
///   (`rustkit-css` `media.rs`); a live scheme belongs in this key.
/// - Page zoom: the engine has no zoom input; a zoom that changes the viewport
///   or the device pixel ratio arrives as a resize, a relayout script did not
///   ask for.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct StyleMemoKey {
    pub(crate) view: Option<EngineViewId>,
    pub(crate) document: *const Document,
    pub(crate) external_sheets: usize,
    pub(crate) viewport: Option<(f32, f32)>,
    pub(crate) focus: Option<rustkit_dom::NodeId>,
    /// CH2.E22: the page's focused element and whether it matches
    /// `:focus-visible`: the focus pseudo-classes style it and the
    /// elements above it.
    pub(crate) page_focus: Option<(usize, bool)>,
    /// The hovered and the pressed element: `:hover` and `:active` style
    /// them and the elements above them.
    pub(crate) hover: Option<usize>,
    pub(crate) active: Option<usize>,
    /// How many web faces the view's font partition has loaded (the loader
    /// only grows a partition, so the count names the set): `ch` lengths
    /// resolve against the element's font, so a face arriving between two
    /// builds can change a cascade.
    pub(crate) fonts: usize,
    /// CQ1: the laid-out container sizes the build answers `@container`
    /// queries with (`containers_fingerprint`).
    pub(crate) containers: u64,
}

/// A fingerprint of a view's measured container sizes: a build that answers
/// its `@container` queries with other sizes is another cascade.
pub(crate) fn containers_fingerprint(sizes: &container_query::MeasuredContainers) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut entries: Vec<_> = sizes.iter().map(|(n, (i, b))| (*n, i.to_bits(), b.to_bits())).collect();
    entries.sort_unstable();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    entries.hash(&mut h);
    h.finish()
}

/// What the build in progress does with the memo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MemoUse {
    Record,
    Replay,
    Verify,
}

/// Which of an element's two generated boxes a memoized pseudo style is for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Pseudo {
    Before,
    After,
}

/// Per-element cascade results from one build, for the next build of the
/// same page to replay. `key` is None until a build has recorded into it.
pub(crate) struct StyleMemo {
    pub(crate) verify: bool,
    pub(crate) key: Option<StyleMemoKey>,
    /// Boxed: a `ComputedStyle` is ~1.5 KB, and unboxed tables of them cost
    /// the recording build more in fresh pages and rehash copies than the
    /// replay saves (wikipedia: ~11k entries).
    pub(crate) styles: HashMap<rustkit_dom::NodeId, LayoutStyle>,
    /// `::before`/`::after` cascades; None records that no rule matched.
    pub(crate) pseudos: HashMap<(rustkit_dom::NodeId, Pseudo), Option<Box<ComputedStyle>>>,
    pub(crate) in_build: Option<MemoUse>,
    pub(crate) hits: usize,
    /// Replay lookups the recording did not cover. Each one cascades in
    /// full, without a rule index (a replaying build does not build one).
    pub(crate) misses: usize,
    pub(crate) mismatches: usize,
    pub(crate) tree_reuse: TreeReuse,
    /// The recording build's finished, not yet laid out box tree.
    pub(crate) tree: Option<LayoutBox>,
    /// `width=`/`height=` of every `<img>` box in `tree`, by the box's
    /// identity: what a reuse needs to resolve its natural size again.
    pub(crate) tree_images: HashMap<usize, (Option<f32>, Option<f32>)>,
    /// An `<img>` box the recording could not name. No tree is kept.
    pub(crate) tree_unusable: bool,
    /// Boxes a verifying build found different from the kept tree.
    pub(crate) tree_mismatches: usize,
    /// TREE-REUSE (a): kept across script writes (`RetainedStylesScope`). Its entries are then
    /// replayed only for elements outside `stale` whose parents' styles did not change.
    pub(crate) retained: bool,
    /// Elements script writes reached since their entry was cascaded.
    pub(crate) stale: HashSet<rustkit_dom::NodeId>,
    /// Elements this build cascaded to a style other than their entry's (or with no entry): their
    /// children cascade too.
    pub(crate) changed: HashSet<rustkit_dom::NodeId>,
    /// Elements this build cascaded: their `::before`/`::after` cascade too.
    pub(crate) recomputed: HashSet<rustkit_dom::NodeId>,
    /// The script-set control state (checkedness, values) the entries were cascaded with.
    pub(crate) controls: u64,
    /// Relayouts in a row the styles were not kept across (`RETAINED_IDLE`).
    pub(crate) untrusted_run: u32,
}

/// After this many relayouts in a row that script writes alone did not ask for (an animation, a
/// resize, a load), a view lets its retained styles go and its builds stop recording them, until
/// script writes come again: the memo holds a computed style per element (#1246 R1 item 5), and
/// recording one costs every such build a copy of each.
pub(crate) const RETAINED_IDLE: u32 = 8;

/// The script-set control state a cascade reads (`:checked`, `:placeholder-shown`): retained
/// styles cascaded under other control state are not replayed (TREE-REUSE a).
pub(crate) fn retained_controls_fingerprint(lay: &layout_ctx::ViewLayout) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut checked: Vec<(usize, bool)> = lay.checked_states.borrow().iter().map(|(k, v)| (*k, *v)).collect();
    checked.sort_unstable();
    checked.hash(&mut h);
    let mut values: Vec<(usize, String)> =
        lay.edit_states.borrow().iter().map(|(k, v)| (*k, v.value())).collect();
    values.sort_unstable();
    values.hash(&mut h);
    h.finish()
}

impl StyleMemo {
    /// An empty memo a view keeps across script writes (TREE-REUSE a). It keeps no box tree.
    pub(crate) fn retained(verify: bool) -> Self {
        StyleMemo {
            verify,
            key: None,
            styles: HashMap::new(),
            pseudos: HashMap::new(),
            in_build: None,
            hits: 0,
            misses: 0,
            mismatches: 0,
            tree_reuse: TreeReuse::Off,
            tree: None,
            tree_images: HashMap::new(),
            tree_unusable: false,
            tree_mismatches: 0,
            retained: true,
            stale: HashSet::new(),
            changed: HashSet::new(),
            recomputed: HashSet::new(),
            controls: 0,
            untrusted_run: 0,
        }
    }

    /// A recording starts: nothing kept for an earlier one describes it.
    pub(crate) fn forget_tree(&mut self) {
        self.tree = None;
        self.tree_images.clear();
        self.tree_unusable = false;
        self.tree_mismatches = 0;
    }


    pub(crate) fn memoized(&self) -> usize {
        self.styles.len() + self.pseudos.len()
    }
}

thread_local! {
    /// Set by `StyleMemoScope` for the span of `load_subresources`.
    pub(crate) static STYLE_MEMO: std::cell::RefCell<Option<StyleMemo>> =
        const { std::cell::RefCell::new(None) };
}

/// Sets a view's build flag (`ViewLayout::retain_script_unlaid_now`, `keep_forced_tree_now`) for
/// one build, and clears it when dropped, also if the build unwinds: a flag left set would make a
/// later build keep a tree it should not.
pub(crate) struct FlagGuard<'a>(&'a Cell<bool>);

impl<'a> FlagGuard<'a> {
    pub(crate) fn set(flag: &'a Cell<bool>) -> Self {
        flag.set(true);
        Self(flag)
    }
}

impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Holds the armed memo aside for one build that must neither replay nor
/// record (a forced layout from script), and puts it back on drop, also
/// when the build unwinds.
pub(crate) struct StyleMemoAside(pub(crate) Option<StyleMemo>);

impl StyleMemoAside {
    pub(crate) fn take() -> Self {
        Self(STYLE_MEMO.with(|m| m.borrow_mut().take()))
    }
}

impl Drop for StyleMemoAside {
    fn drop(&mut self) {
        let memo = self.0.take();
        // try_: a panic inside a memo borrow must not become a double panic.
        STYLE_MEMO.with(|m| {
            if let Ok(mut slot) = m.try_borrow_mut() {
                *slot = memo;
            }
        });
    }
}

/// Arms the memo for the builds inside one `load_subresources`: the first
/// build records, a later one with an equal key replays. Dropping it (also on
/// an early `?` return) discards the memo, so no build outside that span —
/// in particular none after page script has run — can read it.
///
/// The memo is thread-local and the span crosses `load_images(..).await`.
/// That is sound on the engine's `current_thread` runtime. Were the task ever
/// to resume on another thread, its builds would find no memo there and
/// cascade in full: a lost speedup, never a wrong replay.
///
/// Arming inside an armed span joins it: the inner scope keeps the outer
/// recording and leaves discarding it to the outer scope.
pub(crate) struct StyleMemoScope {
    pub(crate) owner: bool,
}

impl StyleMemoScope {
    pub(crate) fn arm() -> Option<Self> {
        Self::arm_with_tree(RestyleMode::Reuse, TreeReuse::Reuse)
    }

    #[cfg(test)]
    pub(crate) fn arm_with(mode: RestyleMode) -> Option<Self> {
        Self::arm_with_tree(mode, TreeReuse::Off)
    }

    pub(crate) fn arm_with_tree(mode: RestyleMode, tree_reuse: TreeReuse) -> Option<Self> {
        if mode == RestyleMode::Off {
            return None;
        }
        if STYLE_MEMO.with(|m| m.borrow().is_some()) {
            return Some(StyleMemoScope { owner: false });
        }
        STYLE_MEMO.with(|m| {
            *m.borrow_mut() = Some(StyleMemo {
                verify: mode == RestyleMode::Verify,
                key: None,
                styles: HashMap::new(),
                pseudos: HashMap::new(),
                in_build: None,
                hits: 0,
                misses: 0,
                mismatches: 0,
                tree_reuse,
                tree: None,
                tree_images: HashMap::new(),
                tree_unusable: false,
                tree_mismatches: 0,
                retained: false,
                stale: HashSet::new(),
                changed: HashSet::new(),
                recomputed: HashSet::new(),
                controls: 0,
                untrusted_run: 0,
            })
        });
        Some(StyleMemoScope { owner: true })
    }
}

impl Drop for StyleMemoScope {
    fn drop(&mut self) {
        if self.owner {
            STYLE_MEMO.with(|m| *m.borrow_mut() = None);
        }
    }
}

/// One build's use of the memo, decided from its key at build start.
/// Dropping it ends the build: a recording becomes replayable.
pub(crate) struct StyleMemoBuild {
    pub(crate) use_: MemoUse,
}

impl StyleMemoBuild {
    /// True when this build takes its styles from the recording, so it has
    /// no use for a rule index.
    pub(crate) fn replays(&self) -> bool {
        self.use_ == MemoUse::Replay
    }
}

impl StyleMemoBuild {
    pub(crate) fn begin(key: StyleMemoKey) -> Option<Self> {
        STYLE_MEMO.with(|m| {
            let mut slot = m.borrow_mut();
            let memo = slot.as_mut()?;
            let use_ = match &memo.key {
                None => {
                    memo.key = Some(key);
                    memo.forget_tree();
                    MemoUse::Record
                }
                Some(recorded) if *recorded == key => match memo.verify {
                    true => MemoUse::Verify,
                    false => MemoUse::Replay,
                },
                // Something style-relevant moved (a resize, a focus change, a
                // web font): the recording describes a different build. Start
                // over from this one, for a later build with its key.
                Some(_) => {
                    memo.key = Some(key);
                    memo.styles.clear();
                    memo.pseudos.clear();
                    memo.stale.clear();
                    memo.forget_tree();
                    MemoUse::Record
                }
            };
            memo.changed.clear();
            memo.recomputed.clear();
            memo.in_build = Some(use_);
            memo.hits = 0;
            memo.misses = 0;
            memo.mismatches = 0;
            Some(StyleMemoBuild { use_ })
        })
    }
}

impl Drop for StyleMemoBuild {
    fn drop(&mut self) {
        STYLE_MEMO.with(|m| {
            if let Some(memo) = m.borrow_mut().as_mut() {
                if let Some(use_) = memo.in_build.take() {
                    if use_ != MemoUse::Record {
                        info!(
                            ?use_,
                            hits = memo.hits,
                            misses = memo.misses,
                            mismatches = memo.mismatches,
                            memoized = memo.memoized(),
                            "Incremental restyle"
                        );
                    }
                }
            }
        });
    }
}

/// ROOT-REM: `<html>`'s font-size moved since this view's last build. Retained entries were
/// cascaded under the old `rem` (a `line-height: 1.5rem` is resolved in the cascade), so this
/// build cascades every element afresh and records again.
pub(crate) fn forget_styles_for_root_font() {
    STYLE_MEMO.with(|m| {
        if let Some(memo) = m.borrow_mut().as_mut() {
            if matches!(memo.in_build, Some(MemoUse::Replay | MemoUse::Verify)) {
                memo.in_build = Some(MemoUse::Record);
            }
            memo.styles.clear();
            memo.pseudos.clear();
            memo.stale.clear();
            memo.forget_tree();
        }
    });
}

/// ROOT-REM: absolutize the root element's own `font-size` against the initial value (16px):
/// `em`, `%` and `rem` on `<html>` all refer to it (css-values-4 §6.1.1), viewport units and
/// math functions to the viewport when the build knows it. Returns the px.
pub(crate) fn absolutize_root_font_size(style: &mut ComputedStyle, viewport: Option<(f32, f32)>) -> f32 {
    use rustkit_css::Length;
    const INITIAL: f32 = 16.0;
    let px = match &style.font_size {
        Length::Px(px) => Some(*px),
        Length::Em(v) | Length::Rem(v) => Some(v * INITIAL),
        Length::Percent(p) => Some(p / 100.0 * INITIAL),
        Length::Zero => Some(0.0),
        other @ (Length::Vw(_)
        | Length::Vh(_)
        | Length::Vmin(_)
        | Length::Vmax(_)
        | Length::Min(_)
        | Length::Max(_)
        | Length::Clamp(_)
        | Length::Calc(_)) => viewport.map(|(vw, vh)| {
            other.to_px_with_viewport(INITIAL, INITIAL, INITIAL, vw, vh).max(0.0)
        }),
        other => {
            // Keywords, `smaller`/`larger` and the rest are px or em by now; a form not listed
            // above would keep its length as written and publish 16px.
            debug_assert!(false, "root font-size not absolutized: {other:?}");
            None
        }
    };
    match px {
        Some(px) => {
            style.font_size = Length::Px(px);
            px
        }
        None => INITIAL,
    }
}

/// The cascade for `node`, through the memo when the build in progress has
/// one. `compute` is the full cascade; it runs outside the memo's borrow.
/// Share the memo entry with its layout box until a style write separates them.
pub(crate) fn memoized_style(
    node: rustkit_dom::NodeId,
    compute: impl FnOnce() -> ComputedStyle,
) -> LayoutStyle {
    memoized_element_style(node, None, compute)
}

/// [`memoized_style`] for an element under `dom_parent`. A retained memo (TREE-REUSE a) replays
/// the element's entry only when no script write reached it and neither its DOM parent nor the
/// element whose children are being built (`RetainParent`) cascaded to a new style this build.
/// Otherwise it cascades, keeps the result, and marks the element changed if the style moved.
pub(crate) fn memoized_element_style(
    node: rustkit_dom::NodeId,
    dom_parent: Option<rustkit_dom::NodeId>,
    compute: impl FnOnce() -> ComputedStyle,
) -> LayoutStyle {
    // In a retained build: Some(true) replays, Some(false) cascades and keeps.
    let retained = STYLE_MEMO.with(|m| {
        let slot = m.borrow();
        let memo = slot.as_ref()?;
        if !memo.retained || !matches!(memo.in_build, Some(MemoUse::Replay | MemoUse::Verify)) {
            return None;
        }
        let parent_changed = |p: Option<rustkit_dom::NodeId>| p.is_some_and(|p| memo.changed.contains(&p));
        let built_under = RETAIN_PARENTS.with(|s| s.borrow().last().copied());
        // Built outside every element's scope (body, under the root): any change may be its parent's.
        let unknown_parent = built_under.is_none() && !memo.changed.is_empty();
        // A replay would serve the element: no write reached it, it has an entry, and no element its
        // style inherits from cascaded to a new style this build.
        let serves = !(memo.stale.contains(&node)
            || parent_changed(dom_parent)
            || parent_changed(built_under)
            || unknown_parent
            || !memo.styles.contains_key(&node));
        Some((serves && !memo.verify, serves))
    });
    match retained {
        None => memoized_style_through_memo(node, compute),
        Some((true, _)) => {
            let hit = STYLE_MEMO.with(|m| {
                let mut slot = m.borrow_mut();
                let memo = slot.as_mut()?;
                memo.hits += 1;
                memo.styles.get(&node).cloned()
            });
            hit.unwrap_or_else(|| LayoutStyle::from(compute()))
        }
        Some((false, serves)) => {
            let fresh = LayoutStyle::from(compute());
            STYLE_MEMO.with(|m| {
                if let Some(memo) = m.borrow_mut().as_mut() {
                    memo.stale.remove(&node);
                    let differs = memo.styles.get(&node).is_none_or(|old| !same_computed_style(old, &fresh));
                    if differs {
                        memo.changed.insert(node);
                    }
                    memo.misses += 1;
                    // A verifying build counts the elements a replay would have served, and wrongly:
                    // not the ones a write reached or whose parent changed, which cascade anyway.
                    if memo.verify && differs && serves {
                        memo.mismatches += 1;
                        #[cfg(test)]
                        RETAINED_MISMATCHES.with(|c| c.set(c.get() + 1));
                        warn!(?node, "Retained styles: a replay would differ from a fresh cascade");
                    }
                    memo.recomputed.insert(node);
                    memo.styles.insert(node, fresh.clone());
                }
            });
            fresh
        }
    }
}

/// In a retained build, `node` animates or may: its children and its pseudos cascade.
///
/// Cost: "may" includes declaring a transition, so `transition: all` (or any
/// transition) on a page wrapper makes its whole subtree cascade on every
/// script relayout, as without retained styles; the retained build saves
/// nothing under it. Telling a transition on a non-inherited property (or one
/// that is not running) apart would recover that; it is left conservative.
pub(crate) fn note_retained_animating(node: rustkit_dom::NodeId) {
    STYLE_MEMO.with(|m| {
        if let Some(memo) = m.borrow_mut().as_mut() {
            if memo.retained && matches!(memo.in_build, Some(MemoUse::Replay | MemoUse::Verify)) {
                memo.changed.insert(node);
                memo.recomputed.insert(node);
            }
        }
    });
}

thread_local! {
    /// The elements whose children the build is building, innermost last (`RetainParent`).
    pub(crate) static RETAIN_PARENTS: std::cell::RefCell<Vec<rustkit_dom::NodeId>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Names `node` as the element whose children are built inside this scope: a child a retained
/// memo replays must not be under an element whose style changed (TREE-REUSE a).
pub(crate) struct RetainParent(#[allow(dead_code)] TlsVecGuard<rustkit_dom::NodeId>);

impl RetainParent {
    pub(crate) fn enter(node: rustkit_dom::NodeId) -> Self {
        Self(TlsVecGuard::push(&RETAIN_PARENTS, node))
    }
}

pub(crate) fn memoized_style_through_memo(
    node: rustkit_dom::NodeId,
    compute: impl FnOnce() -> ComputedStyle,
) -> LayoutStyle {
    through_memo(
        |m| &mut m.styles,
        node,
        |s| s.clone(),
        |b| b.clone(),
        |b, s| same_computed_style(b, s),
        || LayoutStyle::from(compute()),
    )
}

/// The `::before`/`::after` cascade for `node`, through the memo like
/// `memoized_style`.
pub(crate) fn memoized_pseudo_style(
    node: rustkit_dom::NodeId,
    pseudo: Pseudo,
    compute: impl FnOnce() -> Option<ComputedStyle>,
) -> Option<ComputedStyle> {
    // A retained memo (TREE-REUSE a): an element that cascaded this build cascades its pseudos.
    let retained = STYLE_MEMO.with(|m| {
        let slot = m.borrow();
        let memo = slot.as_ref()?;
        if !memo.retained || !matches!(memo.in_build, Some(MemoUse::Replay | MemoUse::Verify)) {
            return None;
        }
        Some(memo.recomputed.contains(&node) || memo.verify || !memo.pseudos.contains_key(&(node, pseudo)))
    });
    if let Some(must) = retained {
        if !must {
            let hit = STYLE_MEMO.with(|m| {
                m.borrow().as_ref().and_then(|memo| memo.pseudos.get(&(node, pseudo)).map(|s| s.as_deref().cloned()))
            });
            if let Some(hit) = hit {
                return hit;
            }
        }
        let fresh = compute();
        STYLE_MEMO.with(|m| {
            if let Some(memo) = m.borrow_mut().as_mut() {
                memo.pseudos.insert((node, pseudo), fresh.as_ref().map(|s| Box::new(s.clone())));
            }
        });
        return fresh;
    }
    through_memo(
        |m| &mut m.pseudos,
        (node, pseudo),
        |s| s.as_ref().map(|s| Box::new(s.clone())),
        |b| b.as_deref().cloned(),
        |b, s| match (b, s) {
            (None, None) => true,
            (Some(b), Some(s)) => same_computed_style(b, s),
            _ => false,
        },
        compute,
    )
}

/// Record, replay or verify one memo entry, per the build in progress.
/// Values are stored as `S` (`store`) and handed back as `T` (`load`).
pub(crate) fn through_memo<K: std::hash::Hash + Eq + std::fmt::Debug, T, S>(
    table: fn(&mut StyleMemo) -> &mut HashMap<K, S>,
    key: K,
    store: fn(&T) -> S,
    load: fn(&S) -> T,
    same: fn(&S, &T) -> bool,
    compute: impl FnOnce() -> T,
) -> T {
    let use_ = STYLE_MEMO.with(|m| m.borrow().as_ref().and_then(|memo| memo.in_build));
    match use_ {
        None => compute(),
        Some(MemoUse::Record) => {
            let value = compute();
            STYLE_MEMO.with(|m| {
                if let Some(memo) = m.borrow_mut().as_mut() {
                    table(memo).insert(key, store(&value));
                }
            });
            value
        }
        Some(MemoUse::Replay) => {
            let hit = STYLE_MEMO.with(|m| {
                let mut slot = m.borrow_mut();
                let memo = slot.as_mut()?;
                let value = table(memo).get(&key).map(load);
                match value.is_some() {
                    true => memo.hits += 1,
                    false => memo.misses += 1,
                }
                value
            });
            hit.unwrap_or_else(compute)
        }
        Some(MemoUse::Verify) => {
            let fresh = compute();
            STYLE_MEMO.with(|m| {
                if let Some(memo) = m.borrow_mut().as_mut() {
                    let differs = table(memo).get(&key).map(|recorded| !same(recorded, &fresh));
                    if let Some(differs) = differs {
                        memo.hits += 1;
                        if differs {
                            memo.mismatches += 1;
                            warn!(?key, "Incremental restyle: memoized style differs from a fresh cascade");
                        }
                    }
                }
            });
            fresh
        }
    }
}

/// Field-for-field equality through `Debug`, with the custom-property map
/// compared as a map: its `Debug` order depends on each map's hasher seed.
pub(crate) fn same_computed_style(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    if a.custom_properties != b.custom_properties {
        return false;
    }
    let strip = |s: &ComputedStyle| {
        let mut s = s.clone();
        s.custom_properties = Default::default();
        format!("{s:?}")
    };
    strip(a) == strip(b)
}
