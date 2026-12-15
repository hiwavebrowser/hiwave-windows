//! A first class change on `<html>` has no saved pre-layout tree. A large
//! page can keep the immutable styles instead. Only reuse one if the
//! element cannot match any ancestor-dependent rule and its parent's
//! computed style still agrees. A changed parent forces a cascade, but
//! inheritance stops propagating once a descendant computes its old style.
use crate::forced_reuse::{self, Stamp};
use crate::layout_ctx::{BuildView, LayoutCtx, ViewLayout};
use rustkit_css::Stylesheet;
use rustkit_dom::Document;
use rustkit_layout::{hashers::FxHashMap, ElementIdentity, LayoutBox, LayoutStyle};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

// Bound both maps. A node beyond the limit simply cascades and builds
// its own selector as usual. Keep no second tree on page load.
const LIMIT: usize = 65_536;

pub(crate) struct Snapshot {
    stamp: Stamp,
    class: Option<String>,
    styles: FxHashMap<usize, LayoutStyle>,
    identities: FxHashMap<usize, Arc<ElementIdentity>>,
    replay: bool,
}

pub(crate) struct Publication(Rc<ViewLayout>);

impl Publication {
    /// Only the published, single-write root replay can supply a layout.
    pub fn can_repaint(&self) -> bool {
        replayed(&self.0) && !self.0.container_rules.get() && !self.0.cq_units_seen.get()
    }

    pub fn begin(
        ctx: &LayoutCtx,
        build: &BuildView,
        doc: &Rc<Document>,
        bounds: (u32, u32),
        previous: Option<Snapshot>,
    ) -> Option<Self> {
        let lay = build.lay.as_ref()?;
        // Only a declared paint change to the document element can
        // supply a previous snapshot. Every other input must agree.
        if !forced_reuse::keeps_trees()
            || forced_reuse::verifies()
            || doc.has_shadow_roots()
            || forced_reuse::animations_refuse(lay).is_some()
            || lay.container_unsettled.get() != 0
            || lay.scrollbars_unsettled.get() != 0
        {
            return None;
        }
        let html = doc.document_element()?;
        let class = html.get_attribute("class").map(str::to_owned);
        let stamp = Stamp::take(ctx, lay, doc, build, bounds);
        let old = previous.filter(|s| s.class != class).and_then(|s| {
            s.stamp
                .single_write(&stamp)
                .then_some((s.styles, s.identities))
        });
        if old.is_none() && lay.want_script_unlaid.get() {
            return None;
        }
        let replay = old.is_some();
        let (styles, identities) = old.unwrap_or_default();
        *lay.root_styles.borrow_mut() = Some(Snapshot {
            stamp,
            class,
            replay,
            styles,
            identities,
        });
        Some(Self(lay.clone()))
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        let mut slot = self.0.root_styles.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|s| s.replay || s.identities.len() < 1024)
            || forced_reuse::animations_refuse(&self.0).is_some()
        {
            *slot = None;
        }
    }
}

// Use the same prepared selectors as the matcher. With only compound
// selectors and ".ancestor .subject", no sibling can affect a match,
// and an ancestor without one of these classes is invisible to the walk.
#[derive(Default)]
struct Reads {
    ancestors: HashSet<String>,
    targets: HashSet<String>,
}
impl Reads {
    fn add(&mut self, selector: &crate::PreparedSelector) -> Option<()> {
        use crate::{PreparedSelector, SubjectCompound};
        match selector {
            PreparedSelector::List(members) => {
                for member in members {
                    self.add(member)?;
                }
            }
            PreparedSelector::Complex {
                tokens,
                subject: SubjectCompound::ClassesOnly(classes),
                compounds,
                ..
            } if tokens.len() == 2 && tokens[0].1 == " " && !classes.is_empty() => {
                // Only a positive, required class can make a missing ancestor harmless.
                let class = compounds.first()?.classes.first()?;
                if tokens[0].0.strip_prefix('.') != Some(class.as_str()) {
                    return None;
                }
                self.ancestors.insert(class.clone());
                self.targets.insert(classes[0].clone());
            }
            PreparedSelector::Complex {
                tokens, subject, ..
            } if tokens.len() == 1 && subject.is_context_free() => {}
            _ => return None,
        }
        Some(())
    }
    fn new(sheets: &[Stylesheet]) -> Option<Self> {
        let ix = crate::document_rule_index(sheets)?;
        let mut reads = Self::default();
        for rule in &ix.prepared {
            reads.add(rule)?;
        }
        (!reads.targets.is_empty()).then_some(reads)
    }
}

struct Active {
    snapshot: Snapshot,
    reads: Reads,
    parent_same: bool,
    text_hits: usize,
    hits: usize,
    changed: usize,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

pub(crate) struct Walk {
    previous: Option<Active>,
    lay: Option<Rc<ViewLayout>>,
}

impl Walk {
    pub fn begin(ctx: &LayoutCtx, sheets: &[Stylesheet], enabled: bool) -> Self {
        let lay = ctx.building_lay();
        let active = lay.as_ref().and_then(|lay| {
            if !lay.retain_script_unlaid_now.get() {
                return None;
            }
            let snapshot = lay.root_styles.borrow_mut().take()?;
            if !enabled || !snapshot.replay && !snapshot.styles.is_empty() {
                return None;
            }
            Some(Active {
                snapshot,
                reads: Reads::new(sheets)?,
                text_hits: 0,
                parent_same: false,
                hits: 0,
                changed: 0,
            })
        });
        Self {
            previous: ACTIVE.replace(active),
            lay,
        }
    }
}

impl Drop for Walk {
    fn drop(&mut self) {
        if let Some(active) = ACTIVE.replace(self.previous.take()) {
            let s = active.snapshot;
            tracing::info!(
                replay = s.replay,
                styles = s.styles.len(),
                reused = active.hits,
                changed = active.changed,
                text_reused = active.text_hits,
                "Root styles"
            );
            // A successful walk leaves its snapshot until Publication ends.
            // A rejected walk must not authorize reuse of laid-out boxes.
            *self.lay.as_ref().unwrap().root_styles.borrow_mut() = Some(s);
        }
    }
}

pub(crate) fn reuse(id: usize, class: Option<&str>) -> Option<LayoutStyle> {
    ACTIVE.with_borrow_mut(|active| {
        let active = active.as_mut()?;
        if !active.parent_same
            || class.is_some_and(|s| {
                s.split_whitespace()
                    .any(|c| active.reads.targets.contains(c))
            })
        {
            return None;
        }
        let style = active.snapshot.styles.get(&id)?;
        active.hits += 1;
        Some(style.clone())
    })
}

pub(crate) fn text_style(
    id: usize,
    make: impl FnOnce() -> rustkit_css::ComputedStyle,
) -> LayoutStyle {
    if let Some(style) = ACTIVE.with_borrow_mut(|active| {
        let active = active.as_mut()?;
        if !active.parent_same {
            return None;
        }
        let style = active.snapshot.styles.get(&id)?;
        active.text_hits += 1;
        Some(style.clone())
    }) {
        return style;
    }
    let style = LayoutStyle::from(make());
    ACTIVE.with_borrow_mut(|active| {
        if let Some(active) = active.as_mut().filter(|a| !a.snapshot.replay) {
            if active.snapshot.styles.len() < LIMIT {
                active.snapshot.styles.insert(id, style.clone());
            }
        }
    });
    style
}

// A non-id descendant's reported selector is exactly its path. Paths
// start at body, so changing html's class leaves these strings intact.
pub(crate) fn path(id: usize) -> Option<Arc<ElementIdentity>> {
    ACTIVE.with_borrow(|active| {
        let snapshot = &active.as_ref()?.snapshot;
        if !snapshot.replay {
            return None;
        }
        snapshot
            .identities
            .get(&id)
            .filter(|i| !i.selector.starts_with('#'))
            .cloned()
    })
}

#[derive(PartialEq, Eq)]
pub(crate) enum Chain {
    Full,
    Push,
    Borrow,
}

pub(crate) fn chain(class: Option<&str>) -> Chain {
    ACTIVE.with_borrow(|active| {
        let Some(active) = active else {
            return Chain::Full;
        };
        if class.is_some_and(|s| {
            s.split_whitespace()
                .any(|c| active.reads.ancestors.contains(c))
        }) {
            Chain::Push
        } else {
            Chain::Borrow
        }
    })
}

pub(crate) struct Parent(bool);
impl Parent {
    pub fn enter(id: usize, b: &LayoutBox, eligible: bool) -> Option<Self> {
        ACTIVE.with_borrow_mut(|active| {
            let active = active.as_mut()?;
            let s = &mut active.snapshot;
            if !s.replay {
                if let Some(identity) = b.identity.as_ref().filter(|_| s.identities.len() < LIMIT) {
                    s.identities.insert(id, identity.clone());
                }
                if eligible && s.styles.len() < LIMIT {
                    s.styles.insert(id, b.style.clone());
                }
                return None;
            }
            let same = eligible
                && s.styles
                    .get(&id)
                    .is_some_and(|old| std::ptr::eq(&**old, &*b.style) || old == &b.style);
            if !same {
                active.changed += 1;
            }
            Some(Self(std::mem::replace(&mut active.parent_same, same)))
        })
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        ACTIVE.with_borrow_mut(|active| active.as_mut().unwrap().parent_same = self.0);
    }
}

pub(crate) fn replayed(lay: &ViewLayout) -> bool {
    lay.root_styles.borrow().as_ref().is_some_and(|s| s.replay)
}

/// The old tree has already been laid out. Check the payload of every box
/// as well as its style, including anonymous boxes not in the style map.
/// Any layout-resolved style that differs beyond paint is a miss. The
/// caller owns the old tree exclusively and discards it on the first miss.
pub(crate) fn repaint(laid: &mut LayoutBox, fresh: &LayoutBox) -> bool {
    if laid.node_id != fresh.node_id
        || laid.element_id != fresh.element_id
        || laid.identity.as_ref().map(|i| (i.element_id, &i.tag))
            != fresh.identity.as_ref().map(|i| (i.element_id, &i.tag))
        || laid.children.len() != fresh.children.len()
        || laid.box_type != fresh.box_type
        || laid.text_sources != fresh.text_sources
        || laid.position != fresh.position
        || laid.offsets != fresh.offsets
        || laid.stacking_context != fresh.stacking_context
        || laid.z_index != fresh.z_index
        || laid.float != fresh.float
        || laid.clear != fresh.clear
        || laid.table_span != fresh.table_span
        || laid.root_element_height != fresh.root_element_height
        || laid.link_href != fresh.link_href
        || laid.formatting_root != fresh.formatting_root
        || laid.pseudo_animation_key != fresh.pseudo_animation_key
    {
        tracing::debug!(node = ?fresh.node_id, "Root paint box mismatch");
        return false;
    }
    if !std::ptr::eq(&*laid.style, &*fresh.style) {
        if !laid.style.differs_only_in_paint(&fresh.style) {
            tracing::debug!(node = ?fresh.node_id, "Root paint style mismatch");
            return false;
        }
        laid.style = fresh.style.clone();
    }
    laid.identity = fresh.identity.clone();
    laid.focused_caret = fresh.focused_caret;
    laid.focused_selection = fresh.focused_selection;
    laid.children
        .iter_mut()
        .zip(&fresh.children)
        .all(|(old, new)| repaint(old, new))
}
