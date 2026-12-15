//! Recolor existing backgrounds without walking or reshaping the rest
//! of the page. A frame already sent to the window must stay immutable.

use crate::{forced_reuse, BoxType, DisplayList, LayoutBox, ViewState};
use rustkit_css::Color;
use std::sync::{Arc, Weak};

/// The spare differs from the current list only at the recorded slots.
/// A weak identity check is required even for equal-sized lists.
pub(crate) struct Spare {
    current: Weak<DisplayList>,
    old: Weak<DisplayList>,
    buffer: Option<Arc<DisplayList>>,
    changes: Vec<(usize, Color)>,
}

impl Spare {
    /// Color cannot change a scroll container's hit regions. Require the
    /// exact pair of frames, since a relayout can occur between commits.
    pub(crate) fn connects(&self, old: &Arc<DisplayList>, new: &Arc<DisplayList>) -> bool {
        self.old.ptr_eq(&Arc::downgrade(old)) && self.current.ptr_eq(&Arc::downgrade(new))
    }
}

/// Test the exact laid style before applying any paint copies. The existing
/// subtree checks cover shape and identity. Refuse changes to any other
/// painted value, including inherited text colors or control contents.
pub(crate) fn color_only(laid: &LayoutBox, fresh: &LayoutBox) -> bool {
    fn unchanged(a: &LayoutBox, b: &LayoutBox) -> bool {
        a.box_type == b.box_type
            && a.style == b.style
            && a.focused_caret == b.focused_caret
            && a.focused_selection == b.focused_selection
            && a.children.len() == b.children.len()
            && a.children
                .iter()
                .zip(&b.children)
                .all(|(a, b)| unchanged(a, b))
    }
    if !matches!(laid.box_type, BoxType::Block)
        || laid.box_type != fresh.box_type
        || laid.focused_caret != fresh.focused_caret
        || laid.focused_selection != fresh.focused_selection
        || laid.style.background_color == fresh.style.background_color
        || laid.children.len() != fresh.children.len()
        || !laid
            .children
            .iter()
            .zip(&fresh.children)
            .all(|(a, b)| unchanged(a, b))
    {
        return false;
    }
    let mut expected = (*laid.style).clone();
    expected.background_color = fresh.style.background_color;
    expected == *fresh.style
}

pub(crate) fn eligible(view: &ViewState) -> bool {
    !view.animation_list_behind
        && view.doc_selection.is_none()
        && view.lay.select_popup.borrow().is_none()
        && !view.lay.container_rules.get()
        && !view.lay.cq_units_seen.get()
        && forced_reuse::animations_refuse(&view.lay).is_none()
}

pub(crate) fn patch(
    view: &ViewState,
    colors: &[(usize, Color, Color)],
) -> Option<Arc<DisplayList>> {
    if colors.is_empty() || !eligible(view) {
        return None;
    }
    let list = view.display_list.as_ref()?;
    if !list.patchable_backgrounds() {
        return None;
    }
    let _time = crate::time_stage(crate::Stage::DisplayList);
    let mut changes = Vec::with_capacity(colors.len());
    for &(node, old, new) in colors {
        if new.a <= 0.0 || old.a <= 0.0 {
            return None;
        }
        changes.push((list.background_slot(node, old)?, new));
    }

    // Swap buffers when the window has released the previous frame. First
    // catch the spare up on the last edit, even when this one targets a
    // different node. A fresh Arc also invalidates weak renderer indexes.
    let previous = view
        .lay
        .spare_paint
        .borrow_mut()
        .take()
        .filter(|spare| spare.current.ptr_eq(&Arc::downgrade(list)));
    // Do not pin an entire old list for a one-off edit. The second
    // consecutive patch starts double buffering.
    let buffer = previous.is_some().then(|| Arc::clone(list));
    let mut next = previous
        .and_then(|spare| {
            let mut old = Arc::try_unwrap(spare.buffer?).ok()?;
            for (slot, color) in spare.changes {
                old.set_background_slot(slot, color);
            }
            Some(old)
        })
        .unwrap_or_else(|| (**list).clone());
    for &(slot, color) in &changes {
        next.set_background_slot(slot, color);
    }
    let next = Arc::new(next);
    *view.lay.spare_paint.borrow_mut() = Some(Spare {
        current: Arc::downgrade(&next),
        old: Arc::downgrade(list),
        buffer,
        changes,
    });
    view.lay
        .background_patches
        .set(view.lay.background_patches.get() + 1);
    Some(next)
}
