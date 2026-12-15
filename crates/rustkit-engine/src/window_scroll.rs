//! Window-thread trackpad scrolling. Only the window changes its copy of the
//! frame. The page adopts each absolute position in input order and owns DOM
//! events, hit testing, layout and changes of document.
use crate::{FrameCommit, InputMark, ViewState, WHEEL_GESTURE_HOLD};
use rustkit_layout::{LayoutBox, Position, Rect};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;

type Point = (f32, f32);

/// The page still routes a gesture over an inner scroller. Boxes whose
/// document position cannot be used safely make the whole start page-routed.
/// The first successful window scroll can then latch the rest of the swipe.
#[derive(Debug, Default)]
struct Regions {
    uncertain: bool,
    boxes: Vec<Rect>,
}

impl Regions {
    fn collect(&mut self, b: &LayoutBox, displaced: bool) {
        if self.uncertain {
            return;
        }
        let displaced = displaced
            || matches!(b.position, Position::Fixed | Position::Sticky)
            || !b.style.effective_transform().is_identity();
        if b.is_element_scroller() {
            let axes = b.wheel_axes();
            let max = if axes.0 || axes.1 {
                b.element_scroll_max()
            } else {
                (0.0, 0.0)
            };
            if (axes.0 && max.0 > 0.0) || (axes.1 && max.1 > 0.0) {
                if displaced {
                    self.uncertain = true;
                } else {
                    self.boxes.push(b.dimensions.border_box());
                }
                // A scroll container clips its nested scrollers.
                return;
            }
        }
        let shifted = displaced || b.element_scroll.get() != (0.0, 0.0);
        for child in &b.children {
            self.collect(child, shifted);
        }
    }

    fn allows(&self, (x, y): Point, offset: Point) -> bool {
        let (x, y) = (x + offset.0, y + offset.1);
        !self.uncertain
            && !self
                .boxes
                .iter()
                .any(|r| x >= r.x && y >= r.y && x <= r.x + r.width && y <= r.y + r.height)
    }
}

/// Routing data travels with the layout it describes. Ordinary scroll
/// commits borrow the same region map as the previous frame.
#[derive(Debug, Clone, Default)]
pub struct WheelFrame {
    regions: Option<Arc<Regions>>,
    blocking: Option<Arc<AtomicBool>>,
    epoch: u64,
    acknowledged: u64,
    held: u64,
}

impl WheelFrame {
    pub(crate) fn for_page(
        view: &ViewState,
        previous: Option<&FrameCommit>,
        step: Option<WheelStep>,
    ) -> Self {
        let previous = previous.filter(|p| p.nav_generation == view.nav_id);
        let mut next = previous.map(|p| p.wheel.clone()).unwrap_or_default();
        let same_regions = previous.is_some_and(|p| p.generation == view.frame_generation
            || matches!((&p.list, &view.display_list),
                (Some(old), Some(new)) if new.commands.keeps_wheel_regions(old))
            || matches!((&p.list, &view.display_list, &*view.lay.spare_paint.borrow()),
                (Some(old), Some(new), Some(patch)) if patch.connects(old, new)));
        if !same_regions {
            next.regions = view.layout.as_deref().map(|layout| {
                let mut regions = Regions::default();
                regions.collect(layout, false);
                Arc::new(regions)
            });
        }
        next.blocking = view.bindings.as_ref().map(|b| b.wheel_blocking_flag());
        if let Some(step) = step {
            next.acknowledged = step.id;
            next.held = step.gesture;
        } else if previous.is_some_and(|p| p.scroll_offset != view.scroll_offset) {
            // A script, keyboard scroll, or range clamp wins over any
            // absolute positions already queued against the old offset.
            next.epoch += 1;
            next.held = 0;
        }
        next
    }
}

/// One ordered input. The delta remains on ScrollAt for DOM wheel listeners.
/// A slow step has no position and can only latch after the page routes it.
#[derive(Debug, Clone, Copy)]
pub struct WheelStep {
    pub(crate) nav: u64,
    pub(crate) epoch: u64,
    id: u64,
    gesture: u64,
    pub(crate) position: Option<Point>,
    pub(crate) at: Instant,
}

impl WheelStep {
    pub fn moved(&self) -> bool {
        self.position.is_some()
    }

    pub(crate) fn joins(&self, other: &Self) -> bool {
        self.nav == other.nav
            && self.gesture == other.gesture
            && self.epoch == other.epoch
            && self.moved() == other.moved()
    }

    pub(crate) fn current(&self, frame: &FrameCommit) -> bool {
        self.nav == frame.nav_generation && self.epoch == frame.wheel.epoch
    }
}

#[derive(Default)]
pub struct WindowScroll {
    serial: u64,
    last: Option<WheelStep>,
    pending: Option<WheelStep>,
}

impl WindowScroll {
    /// The same binary can be compared on a real window with the page-only
    /// route by launching it with HIWAVE_WINDOW_SCROLL=0.
    pub fn enabled() -> bool {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ENABLED.get_or_init(|| !std::env::var("HIWAVE_WINDOW_SCROLL").is_ok_and(|v| v == "0"))
    }

    /// Apply a newer page list at the window's most recent position until
    /// the page catches up. Never carry a position across navigations.
    pub fn reconcile(&mut self, frame: &mut FrameCommit) {
        if let Some(mut pending) = self.pending {
            if !pending.current(frame)
                || pending.id <= frame.wheel.acknowledged
                || frame.modal_popup
                || frame.root_scrollbar.is_some()
            {
                self.pending = None;
                if !pending.current(frame) || frame.modal_popup || frame.root_scrollbar.is_some() {
                    self.last = None;
                }
            } else if let Some((x, y)) = pending.position {
                let max = frame.max_scroll_offset;
                frame.scroll_offset = (x.min(max.0), y.min(max.1));
                pending.position = Some(frame.scroll_offset);
                self.pending = Some(pending);
            }
        }
    }

    /// Called for a native gesture only. The caller forwards the step to
    /// the page even if it also presents the offset here.
    pub fn step(
        &mut self,
        frame: &mut FrameCommit,
        point: Point,
        delta: Point,
        began: bool,
        mark: Option<InputMark>,
    ) -> WheelStep {
        let at = mark.map_or_else(Instant::now, |m| m.at);
        let previous = self.last.filter(|s| {
            !began && s.current(frame) && at.saturating_duration_since(s.at) < WHEEL_GESTURE_HOLD
        });
        self.serial += 1;
        let mut step = WheelStep {
            nav: frame.nav_generation,
            epoch: frame.wheel.epoch,
            id: self.serial,
            gesture: previous.map_or(self.serial, |s| s.gesture),
            position: None,
            at,
        };
        let route = &frame.wheel;
        let allowed = match previous {
            Some(s) => s.moved() || (route.acknowledged == s.id && route.held == s.gesture),
            None => {
                began
                    && !route
                        .blocking
                        .as_ref()
                        .is_some_and(|b| b.load(Ordering::Acquire))
                    && route
                        .regions
                        .as_ref()
                        .is_some_and(|r| r.allows(point, frame.scroll_offset))
            }
        };
        let old = frame.scroll_offset;
        let max = frame.max_scroll_offset;
        let next = (
            (old.0 + delta.0).max(0.0).min(max.0),
            (old.1 - delta.1).max(0.0).min(max.1),
        );
        if allowed
            && frame.list.is_some()
            && !frame.visit.chrome
            && !frame.modal_popup
            && frame.root_scrollbar.is_none()
            && next != old
            && delta.0.is_finite()
            && delta.1.is_finite()
        {
            frame.scroll_offset = next;
            step.position = Some(next);
            self.pending = Some(step);
            if let Some(input) = mark {
                if frame.inputs.len() < crate::MAX_PENDING_INPUTS {
                    frame.inputs.push(input);
                } else {
                    frame.inputs_unpresented = frame.inputs_unpresented.saturating_add(1);
                }
            }
            crate::frame_log::window_scroll(frame, delta, began, at);
        }
        self.last = Some(step);
        step
    }

    pub fn end(&mut self) {
        self.last = None;
    }
}
