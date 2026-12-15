//! MULTI-VIEW-TABS (`docs/plans/VIEW-PER-TAB.md` section 3, step 4): a tab
//! hidden behind another one loses the window's focus, as a page in a
//! background tab does in Chrome. Whatever gesture it was in ends there:
//! the release would go to the tab now shown, so this page would never
//! hear it.
//!
//! Hidden: a press in progress is cancelled (`pointercancel`, `:active`
//! cleared, a drag ended without a drop), each key still held hears its
//! `keyup`, an open composition is committed as it stands, and the window
//! hears `blur` with `document.hasFocus()` false. Shown again: `focus`,
//! and `hasFocus()` true. A tab that was never hidden hears neither.

use crate::{
    arm_live_turn, end_live_turn, inspector_glue, Engine, EngineViewId, ScriptOutcome,
    ScriptRecord,
};

impl Engine {
    /// The tab holding view `id` was shown (`focused`) or hidden behind
    /// another one.
    pub fn set_tab_focus(&mut self, id: EngineViewId, focused: bool) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        // Told once per change. A view never hidden is focused already.
        if view.view_blurred != focused {
            return;
        }
        if !focused {
            self.release_held_input(id);
        }
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        view.view_focused = focused;
        view.view_blurred = !focused;
        if let Some(bindings) = view.doc.bindings.as_ref() {
            let _ = bindings.set_view_focused(focused);
        }
        self.fire_window_focus_event(id, if focused { "focus" } else { "blur" });
    }

    /// End the gesture view `id` was in: its release is never coming.
    fn release_held_input(&mut self, id: EngineViewId) {
        // A drag in progress ends without a drop (`dragend`).
        self.cancel_drag(id);
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        let pressed = view.primary_button_down.then_some(view.press_target).flatten();
        let (x, y) = view.pointer_at.unwrap_or((0.0, 0.0));
        view.primary_button_down = false;
        view.press_target = None;
        view.press_settled_focus = false;
        view.compat_mouse_suppressed = false;
        view.select_drag = None;
        view.scrollbar_drag = None;
        view.scrollbar_pressed = None;
        // A Space a focused button took clicks nothing: its keyup below is
        // not the user's.
        view.space_armed = None;
        let keys = std::mem::take(&mut view.keys_held);
        let changed = std::mem::take(&mut *view.lay.active_chain.borrow_mut());
        view.pointer_restyle |= Self::chain_change_restyles(view, |reads| &reads.active, &changed);
        if let Some(target) = pressed {
            let data = rustkit_bindings::MouseEventBindingData {
                client_x: x as f64,
                client_y: y as f64,
                screen_x: x as f64,
                screen_y: y as f64,
                button: -1,
                ..Default::default()
            };
            self.fire_mouse(id, target, "pointercancel", &data);
        }
        for (key_code, key) in keys {
            self.handle_key_up(id, key_code, &key, false, false, false);
        }
        self.unmark_text(id);
        self.settle_pointer_restyle(id);
    }

    /// A keydown the page heard: held until its keyup.
    pub(crate) fn note_key_held(&mut self, id: EngineViewId, key_code: u32, key: &str) {
        if let Some(view) = self.views.get_mut(&id) {
            if !view.keys_held.iter().any(|(code, _)| *code == key_code) {
                view.keys_held.push((key_code, key.to_string()));
            }
        }
    }

    pub(crate) fn note_key_released(&mut self, id: EngineViewId, key_code: u32, _key: &str) {
        if let Some(view) = self.views.get_mut(&id) {
            view.keys_held.retain(|(code, _)| *code != key_code);
        }
    }

    /// `focus` or `blur` at the window, in a live turn as `resize` is.
    fn fire_window_focus_event(&mut self, id: EngineViewId, event_type: &str) {
        let config = &self.config;
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.control.stops_all() {
            return;
        }
        let Some(bindings) = view.doc.bindings.as_ref() else {
            return;
        };
        let source = format!("event:{event_type}");
        let _turn = rustkit_js::DiagTurn::enter("live");
        let armed = arm_live_turn(config, bindings);
        let fired = bindings.fire_lifecycle_event(rustkit_bindings::LifecycleTarget::Window, event_type);
        let stopped = end_live_turn(config, armed, bindings, &source);
        let fired = if stopped.is_some() { Ok(()) } else { fired };
        view.doc.script_log.extend(stopped);
        if let Err(e) = fired {
            let record = ScriptRecord {
                source: source.clone(),
                bytes: 0,
                elapsed_ms: 0,
                outcome: ScriptOutcome::Threw(e.to_string()),
            };
            inspector_glue::log_script(&mut view.doc.script_log, &view.inspector, record);
        }
        inspector_glue::drain_reports(bindings, &view.inspector, &mut view.doc.script_log, &source, 0);
    }
}
