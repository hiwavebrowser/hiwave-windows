//! Skip runs of offscreen paint when reusing a long document at a new scroll offset.
//! All state commands stay in the stream. Unknown bounds and transformed content
//! take the ordinary renderer path, including fixed and sticky positioning.

use crate::cull::paint_bounds;
use rustkit_layout::{DisplayCommand as Cmd, DisplayList};
use std::ops::Range;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub struct ScrollIndex {
    list: Weak<DisplayList>,
    runs: Vec<Run>,
    images_uploaded: bool,
}

struct Run {
    commands: Range<usize>,
    top: f32,
    bottom: f32,
}

impl ScrollIndex {
    // Window rendering has already collected the list's images. An embedded
    // frame must pass them on to its parent for discovery and texture upkeep.
    pub(super) fn window() -> Self {
        Self {
            images_uploaded: true,
            ..Self::default()
        }
    }

    pub(super) fn tracks(&self, list: &Arc<DisplayList>) -> bool {
        self.list.as_ptr() == Arc::as_ptr(list)
    }

    /// Slices in paint order. Keeping only a weak identity means a replaced
    /// list can release its text immediately and its address cannot alias.
    pub fn visible<'a>(
        &mut self,
        list: &'a Arc<DisplayList>,
        y: f32,
        height: f32,
    ) -> Vec<&'a [Cmd]> {
        let commands = &list.commands[..];
        if commands.len() < 256 || !y.is_finite() || !(height > 0.0) {
            return vec![commands];
        }
        if !self.tracks(list) {
            self.list = Arc::downgrade(list);
            self.rebuild(commands);
        }
        let mut start = 0;
        let mut parts = Vec::new();
        for run in &self.runs {
            if run.bottom - y <= 0.0 || run.top - y >= height {
                if start < run.commands.start {
                    parts.push(&commands[start..run.commands.start]);
                }
                start = run.commands.end;
            }
        }
        if start < commands.len() {
            parts.push(&commands[start..]);
        }
        parts
    }

    /// The clip's contents move, so never cull them using their old bounds.
    /// Only the unchanged prefix and suffix use the base list's index.
    pub(super) fn panel_parts<'a>(
        &mut self,
        base: &'a Arc<DisplayList>,
        range: Range<usize>,
        replacement: &'a [Cmd],
        y: f32,
        height: f32,
    ) -> Vec<&'a [Cmd]> {
        let commands = &base.commands[..];
        if commands.len() < 256 || !y.is_finite() || !(height > 0.0) {
            return vec![&commands[..range.start], replacement, &commands[range.end..]];
        }
        if !self.tracks(base) {
            self.list = Arc::downgrade(base);
            self.rebuild(commands);
        }
        let mut parts = Vec::new();
        let mut start = 0;
        // Runs are in paint order. Ignore the entire old range, including
        // any runs inside a clip that started at scroll position zero.
        for segment in [0..range.start, range.end..commands.len()] {
            if segment.start == range.end {
                parts.push(replacement);
                start = range.end;
            }
            let first = self.runs.partition_point(|r| r.commands.start < segment.start);
            for run in &self.runs[first..] {
                if run.commands.end > segment.end {
                    break;
                }
                if run.bottom - y <= 0.0 || run.top - y >= height {
                    if start < run.commands.start {
                        parts.push(&commands[start..run.commands.start]);
                    }
                    start = run.commands.end;
                }
            }
            if start < segment.end {
                parts.push(&commands[start..segment.end]);
            }
        }
        parts
    }

    fn rebuild(&mut self, commands: &[Cmd]) {
        self.runs.clear();
        let mut depth = 0usize;
        'command: for (i, cmd) in commands.iter().enumerate() {
            match cmd {
                Cmd::PushTransform { .. } | Cmd::PushViewportFixed | Cmd::PushWindowSticky(_) => {
                    depth += 1;
                    continue;
                }
                Cmd::PopTransform | Cmd::PopViewportFixed | Cmd::PopWindowSticky => {
                    depth = depth.saturating_sub(1);
                    continue;
                }
                Cmd::Text { .. }
                | Cmd::SolidColor(..)
                | Cmd::FillQuads { .. }
                | Cmd::FillPolygon { .. }
                | Cmd::GradientPolygon { .. }
                | Cmd::FillRect { .. }
                | Cmd::RoundedRect { .. }
                | Cmd::Border { .. }
                    if depth == 0 => {}
                Cmd::Image { .. } if depth == 0 && self.images_uploaded => {}
                _ => continue,
            }
            let Some(rect) = paint_bounds(cmd) else {
                continue;
            };
            let (mut top, mut bottom) = (rect.y, rect.y + rect.height);
            // A decoration and its preceding text must stay in the same slice.
            // A non-text predecessor must also stay if dropping it could make
            // a standalone decoration appear to follow unrelated text.
            let mut end = i + 1;
            while let Some(decoration @ Cmd::TextDecoration { .. }) = commands.get(end) {
                if !matches!(cmd, Cmd::Text { .. }) {
                    continue 'command;
                }
                let Some(bounds) = paint_bounds(decoration) else {
                    continue 'command;
                };
                top = top.min(bounds.y);
                bottom = bottom.max(bounds.y + bounds.height);
                end += 1;
            }
            if let Some(run) = self
                .runs
                .last_mut()
                .filter(|r| r.commands.end == i && r.commands.len() < 32)
            {
                run.commands.end = end;
                run.top = run.top.min(top);
                run.bottom = run.bottom.max(bottom);
            } else {
                self.runs.push(Run {
                    commands: i..end,
                    top,
                    bottom,
                });
            }
        }
    }
}
