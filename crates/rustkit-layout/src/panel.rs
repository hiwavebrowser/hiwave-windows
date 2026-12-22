//! A published scroll edit owns only the replacement clip contents and
//! scrollbar. The original list remains an immutable snapshot, even while a
//! window draws an older offset. Captures can still request a flat vector.
use super::{DisplayCommand as Cmd, DisplayList, LayoutBox, Position};
use std::ops::{Deref, DerefMut, Range};
use std::sync::{Arc, OnceLock};

/// The most scroll panels a list records, and the most `scroll_panel` edits around: one number for both.
pub(super) const MAX_PANELS: usize = 128;

#[derive(Clone, Debug)]
pub(super) struct Slot {
    pub node: usize,
    pub start: usize,
    pub close: usize,
    pub end: usize,
    pub offset: (f32, f32),
}

#[derive(Clone, Debug)]
struct Panel {
    base: Arc<DisplayList>,
    path: Vec<usize>,
    range: Range<usize>,
    replacement: Vec<Cmd>,
    flat: OnceLock<Vec<Cmd>>,
}

impl Panel {
    fn flat(&self) -> &Vec<Cmd> {
        self.flat.get_or_init(|| {
            let mut commands = Vec::with_capacity(self.len());
            commands.extend_from_slice(&self.base.commands[..self.range.start]);
            commands.extend_from_slice(&self.replacement);
            commands.extend_from_slice(&self.base.commands[self.range.end..]);
            commands
        })
    }

    fn len(&self) -> usize {
        self.base.commands.len() - self.range.len() + self.replacement.len()
    }
}

/// Ordinary lists own a vector. A panel edit references one ordinary
/// list directly. Edits never form a linked chain of old frames.
#[derive(Clone, Default)]
pub struct PaintCommands {
    items: Vec<Cmd>,
    panel: Option<Box<Panel>>,
}

impl PaintCommands {
    #[inline]
    pub fn push(&mut self, cmd: Cmd) {
        self.deref_mut().push(cmd);
    }

    pub fn len(&self) -> usize {
        self.panel.as_ref().map_or(self.items.len(), |p| p.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn panel_edit(&self) -> Option<(&Arc<DisplayList>, Range<usize>, &[Cmd])> {
        let p = self.panel.as_deref()?;
        Some((&p.base, p.range.clone(), &p.replacement))
    }

    /// Plain panel edits move no nested scrollers or fixed descendants.
    /// An unrelated frame must still compute its own wheel regions.
    pub fn keeps_wheel_regions(&self, previous: &Arc<DisplayList>) -> bool {
        self.panel.as_ref().is_some_and(|p| {
            let old = previous
                .commands
                .panel
                .as_ref()
                .map_or(previous, |old| &old.base);
            Arc::ptr_eq(&p.base, old)
        })
    }

    pub fn is_panel_edit(&self) -> bool {
        self.panel.is_some()
    }

    /// Every command in paint order, with no flat copy: an edit is walked as its base before the
    /// range, its replacement, then its base after the range. `iter()` and `&list.commands` go
    /// through `Deref` and build (and keep) the flat copy of an edit; a reader that only walks the
    /// commands once, such as the window's region pass on every present, uses this.
    pub fn walk(&self) -> impl Iterator<Item = &Cmd> {
        let (head, middle, tail): (&[Cmd], &[Cmd], &[Cmd]) = match self.panel.as_deref() {
            Some(p) => (&p.base.commands.items[..p.range.start], &p.replacement, &p.base.commands.items[p.range.end..]),
            None => (&self.items, &[], &[]),
        };
        head.iter().chain(middle).chain(tail)
    }

    /// Whether an edit holds a flat copy of its commands (a `Deref` built it). Always false for a
    /// list that owns its vector or an edit nothing flattened: tests pin the readers that must not.
    pub fn is_flattened(&self) -> bool {
        self.panel.as_ref().is_some_and(|p| p.flat.get().is_some())
    }
}

impl std::fmt::Debug for PaintCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.deref().fmt(f)
    }
}

impl PartialEq for PaintCommands {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.deref() == other.deref()
    }
}

impl From<Vec<Cmd>> for PaintCommands {
    fn from(items: Vec<Cmd>) -> Self {
        Self { items, panel: None }
    }
}

impl Deref for PaintCommands {
    type Target = Vec<Cmd>;
    fn deref(&self) -> &Self::Target {
        self.panel.as_deref().map_or(&self.items, Panel::flat)
    }
}

impl DerefMut for PaintCommands {
    fn deref_mut(&mut self) -> &mut Self::Target {
        if let Some(p) = self.panel.take() {
            p.flat();
            self.items = p.flat.into_inner().unwrap();
        }
        &mut self.items
    }
}

impl<'a> IntoIterator for &'a PaintCommands {
    type Item = &'a Cmd;
    type IntoIter = std::slice::Iter<'a, Cmd>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl IntoIterator for PaintCommands {
    type Item = Cmd;
    type IntoIter = std::vec::IntoIter<Cmd>;
    fn into_iter(mut self) -> Self::IntoIter {
        self.deref_mut();
        self.items.into_iter()
    }
}

impl DisplayList {
    /// Exactly one saved offset. Only its clip may change. Everything else
    /// stays in the original draw order, including the surrounding transforms.
    pub fn scroll_panel(
        self: &Arc<Self>,
        layout: &LayoutBox,
        node: usize,
        offset: &mut (f32, f32),
    ) -> Option<Self> {
        let base = self.commands.panel_edit().map_or(self, |(b, _, _)| b);
        if !base.patchable_paint() || base.panels.len() > MAX_PANELS {
            return None;
        }
        let mut slots = base.panels.iter().filter(|slot| slot.node == node);
        let slot = slots.next()?;
        if slots.next().is_some() || slot.end - slot.start > 512 {
            return None;
        }
        let path = match &self.commands.panel {
            Some(edit) => edit.path.clone(),
            None => layout.path_to_node(node)?,
        };
        let b = path.iter().try_fold(layout, |b, &i| b.children.get(i))?;
        if b.node_id != Some(node) {
            return None;
        }
        // Lifted descendants, sticky/fixed translations and deferred
        // outlines may escape or reopen the clip after this range ends.
        fn plain(b: &LayoutBox) -> bool {
            b.style.outline.style == rustkit_css::OutlineStyle::None
                && b.children.iter().all(|c| {
                    // Sticky and relative boxes may have a static layout
                    // position while their computed style still moves them.
                    c.position == Position::Static
                        && c.style.position == rustkit_css::Position::Static
                        && c.sticky_rule.get().is_none()
                        && !c.is_element_scroller()
                        && c.stacking_context.is_none()
                        && plain(c)
                })
        }
        if !b.is_element_scroller() || !plain(b) {
            return None;
        }
        let max = b.element_scroll_max();
        let next = (offset.0.min(max.0).max(0.0), offset.1.min(max.1).max(0.0));
        let mut content = &base.commands[slot.start..slot.close];
        if slot.offset != (0.0, 0.0) {
            if content.first()? != &Self::translate(-slot.offset.0, -slot.offset.1)
                || !matches!(content.last()?, Cmd::PopTransform)
            {
                return None;
            }
            content = &content[1..content.len() - 1];
        }
        let mut replacement = Vec::with_capacity(content.len() + 3);
        if next != (0.0, 0.0) {
            replacement.push(Self::translate(-next.0, -next.1));
        }
        replacement.extend_from_slice(content);
        if next != (0.0, 0.0) {
            replacement.push(Cmd::PopTransform);
        }
        replacement.push(Cmd::PopClip);
        *offset = next;
        b.element_scroll.set(next);
        replacement.extend(super::scroll::scrollbar_commands(b));
        let mut result = Self::new();
        result.commands.panel = Some(Box::new(Panel {
            base: base.clone(),
            path,
            range: slot.start..slot.end,
            replacement,
            flat: OnceLock::new(),
        }));
        Some(result)
    }
}
