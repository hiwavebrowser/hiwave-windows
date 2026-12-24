//! macOS text input (CH2.E3): marked text (a dead key or an IME composing),
//! commits, the Edit menu's commands and Cmd chords, as the content view's
//! `NSTextInputClient` and responder methods hand them to the page.
//!
//! The composition's events are script's (`__rk.compose` in
//! rustkit-bindings' `dom/editing.js`); the order is Chrome 143's, logged
//! by `tools/parity_oracle/composition_log.mjs`.

use crate::{arm_live_turn, end_live_turn, wgate, Engine, EngineViewId, RelayoutCause};
use rustkit_dom::forms::{keyboard, EditCommand, KeyPlatform};
use tracing::debug;

/// A focused text control's text-input state, for the platform's input
/// client: what is marked and selected (UTF-16 offsets into the value) and
/// where the caret is painted (viewport CSS px), so an IME's candidate
/// window sits at the caret.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextInputState {
    pub marked: Option<(usize, usize)>,
    pub selected: (usize, usize),
    pub caret: Option<TextInputCaret>,
}

/// The caret's rectangle in viewport CSS px.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextInputCaret {
    pub x: f32,
    pub y: f32,
    pub height: f32,
}

/// Win32 virtual keys the Cmd chords of a text field use (as the window
/// maps macOS keyCodes): Backspace, Delete and the arrows.
const CMD_EDIT_KEYS: [u32; 6] = [0x08, 0x2E, 0x25, 0x26, 0x27, 0x28];

impl Engine {
    /// The focused `<input>`/`<textarea>` of view `id`, if one has focus.
    fn focused_text_input(&self, id: EngineViewId) -> Option<usize> {
        let focused = self.views.get(&id)?.lay.focused_node.get()?.raw();
        (self.focused_is_text_control(id) && !self.is_editing_host(id, focused)).then_some(focused)
    }

    /// Run `__rk.compose` in the focused text control, then lay out what
    /// its listeners and the edit changed. `None` when no text control has
    /// focus or script answered nothing.
    fn compose(&mut self, id: EngineViewId, action: &str, text: &str) -> Option<serde_json::Value> {
        let node = self.focused_text_input(id)?;
        let view = self.views.get(&id)?;
        if view.control.stops_all() {
            return None;
        }
        let bindings = view.bindings.as_ref()?;
        let _turn = rustkit_js::DiagTurn::enter("live");
        let armed = arm_live_turn(&self.config, bindings);
        let report = bindings.user_compose(node, action, text).unwrap_or_else(|e| {
            debug!(?id, error = %e, "composition listener threw");
            None
        });
        let stopped = end_live_turn(&self.config, armed, bindings, "event:composition");
        if let (Some(stopped), Some(view)) = (stopped, self.views.get_mut(&id)) {
            view.script_log.push(stopped);
        }
        if action != "state" {
            if let Err(e) = self.flush_script_dom_writes(id, Some(RelayoutCause::Input)) {
                debug!(?id, error = %e, "relayout after composition failed");
            }
        }
        report
    }

    /// `setMarkedText:` — a dead key or an IME composing `text` in the
    /// focused text control: the first mark starts a composition over the
    /// selection, each mark replaces what is marked, an empty mark cancels.
    /// Whether anything happened.
    pub fn set_marked_text(&mut self, id: EngineViewId, text: &str) -> bool {
        let _hold = wgate::hold("key");
        self.compose(id, "mark", text)
            .is_some_and(|r| r["changed"] != serde_json::Value::Bool(false))
    }

    /// `insertText:` — commit `text`: in place of the marked text when a
    /// composition is open (compositionend), otherwise as typed text
    /// (`beforeinput`/`input` insertText; a contenteditable host types it).
    /// Whether anything changed.
    pub fn insert_text(&mut self, id: EngineViewId, text: &str) -> bool {
        let _hold = wgate::hold("key");
        if self.compose(id, "commit", text).is_some() {
            return true;
        }
        let Some(focused) = self.views.get(&id).and_then(|v| v.lay.focused_node.get()).map(|n| n.raw()) else {
            return false;
        };
        if self.is_editing_host(id, focused) {
            return self.editable_key(id, focused, 0, text, false);
        }
        if self.focused_text_input(id).is_none() || text.is_empty() {
            return false;
        }
        self.user_edit_command(id, focused, &EditCommand::InsertText(text.to_string()))
            .unwrap_or(false)
    }

    /// `insertText:replacementRange:` with nothing marked: `replace`
    /// (UTF-16 start, length) is the part of the focused field's value the
    /// text replaces, as the press-and-hold accent popover replaces the
    /// letter typed before it. `None` is [`Self::insert_text`].
    pub fn insert_text_replacing(&mut self, id: EngineViewId, text: &str, replace: Option<(usize, usize)>) -> bool {
        if let (Some((start, len)), Some(node)) = (replace, self.focused_text_input(id)) {
            let composing = self
                .compose(id, "state", "")
                .is_some_and(|r| !r["marked"].is_null());
            if !composing {
                if let Some(view) = self.views.get(&id) {
                    if let Some(state) = view.lay.edit_states.borrow().get(&node) {
                        let value = state.value();
                        let byte = |units: usize| -> usize {
                            let mut used = 0;
                            for (i, c) in value.char_indices() {
                                if used >= units {
                                    return i;
                                }
                                used += c.len_utf16();
                            }
                            value.len()
                        };
                        state.set_selection(byte(start), byte(start + len));
                    }
                }
            }
        }
        self.insert_text(id, text)
    }

    /// `unmarkText` — keep what is marked and end the composition.
    /// Whether a composition was open.
    pub fn unmark_text(&mut self, id: EngineViewId) -> bool {
        let _hold = wgate::hold("key");
        self.compose(id, "unmark", "")
            .is_some_and(|r| r["changed"] == serde_json::Value::Bool(true))
    }

    /// The focused text control's marked range, selection and caret, for
    /// the input client's `markedRange`, `selectedRange` and
    /// `firstRectForCharacterRange:`. `None` with no text control focused.
    pub fn text_input_state(&mut self, id: EngineViewId) -> Option<TextInputState> {
        let node = self.focused_text_input(id)?;
        let marked = self.compose(id, "state", "").and_then(|r| {
            let m = r.get("marked")?.as_array()?.clone();
            Some((m.first()?.as_u64()? as usize, m.get(1)?.as_u64()? as usize))
        });
        let view = self.views.get(&id)?;
        let selected = {
            let states = view.lay.edit_states.borrow();
            match states.get(&node) {
                Some(state) => {
                    let value = state.value();
                    let sel = state.selection().normalize();
                    let units = |b: usize| -> usize { value[..b.min(value.len())].encode_utf16().count() };
                    (units(sel.start), units(sel.end))
                }
                None => (0, 0),
            }
        };
        let (sx, sy) = view.scroll_offset;
        let caret = view.display_list.as_ref().and_then(|dl| {
            dl.commands.iter().rev().find_map(|c| match c {
                rustkit_layout::DisplayCommand::TextInput {
                    rect,
                    value,
                    font_size,
                    border_width,
                    focused: true,
                    caret_position: Some(pos),
                    font_family,
                    font_weight,
                    padding,
                    text_color,
                    spacing,
                    ..
                } => Some(control_caret(
                    *rect, value, *pos, *font_size, *border_width, *padding, font_family, *font_weight, *text_color,
                    *spacing,
                )),
                _ => None,
            })
        });
        let caret = caret.map(|c| TextInputCaret { x: c.x - sx, y: c.y - sy, height: c.height });
        Some(TextInputState { marked, selected, caret })
    }

    /// A macOS Cmd chord (CH2.E3). The page hears its keydown first, with
    /// `metaKey`, as Chromium sends a key equivalent to the renderer before
    /// the menu. Whether the page claimed it: a listener cancelled the
    /// keydown, or the focused text field ran it as an edit (Cmd+A/C/X/V/Z,
    /// Cmd+Shift+Z, Cmd+arrows, Cmd+Backspace/Delete). A chord the page did
    /// not claim is the menu's (Cmd+T, Cmd+L, …): the window hands it on.
    pub fn handle_command_key(
        &mut self,
        id: EngineViewId,
        key_code: u32,
        key: &str,
        shift: bool,
        alt: bool,
    ) -> bool {
        self.handle_command_key_if(id, key_code, key, shift, alt, &mut || true)
    }

    /// [`handle_command_key`](Self::handle_command_key), with the chord's
    /// editing default run only if `default_is_ours` says so. It is asked
    /// once, after the keydown went uncancelled and only when there is an
    /// edit to run. The window stops waiting for the page's answer after
    /// 100 ms and gives the chord to the menu (M1e); the menu's Paste or
    /// Undo then edits the field, and a page that reaches the chord late
    /// must not edit again (#1015 R1 nit 1). A refused default is not a
    /// claim. (Since M1g the page protocol dispatches a chord only if its
    /// wait has not run out, and a chord whose keydown has started no
    /// longer goes to the menu at the deadline, so on that path this is a
    /// guard that holds.)
    pub fn handle_command_key_if(
        &mut self,
        id: EngineViewId,
        key_code: u32,
        key: &str,
        shift: bool,
        alt: bool,
        default_is_ours: &mut dyn FnMut() -> bool,
    ) -> bool {
        let _hold = wgate::hold("key");
        let focused = self.views.get(&id).and_then(|v| v.lay.focused_node.get()).map(|n| n.raw());
        if !self.fire_key_mods(id, focused, "keydown", key_code, key, (false, shift, alt, true)) {
            return true;
        }
        let Some(node) = focused else {
            return false;
        };
        if !self.focused_is_text_control(id) {
            return false;
        }
        let platform = KeyPlatform::current();
        let command = keyboard::command_for_key(platform, key_code, key, true, shift, alt);
        if self.is_editing_host(id, node) {
            if command.is_none() && !CMD_EDIT_KEYS.contains(&key_code) {
                return false;
            }
            if !default_is_ours() {
                return false;
            }
            self.editable_key(id, node, key_code, key, true);
            return true;
        }
        if command.is_none() && !CMD_EDIT_KEYS.contains(&key_code) {
            return false;
        }
        if !default_is_ours() {
            return false;
        }
        if let Some(command) = command {
            if self.user_edit_command(id, node, &command).is_none() {
                self.text_key_default(id, node, key_code, key, true, shift, alt);
            }
            return true;
        }
        self.text_key_default(id, node, key_code, key, true, shift, alt);
        true
    }

    /// An Edit menu item (`copy:`, `cut:`, `paste:`, `undo:`, `redo:`,
    /// `selectAll:` reaching the content view): the command in the focused
    /// text field, with its `beforeinput`/`input`, and no keydown (Chrome
    /// fires none for a menu click). Whether a text field took it; false
    /// with none focused.
    pub fn run_edit_command(&mut self, id: EngineViewId, command: &EditCommand) -> bool {
        let _hold = wgate::hold("key");
        let Some(focused) = self.views.get(&id).and_then(|v| v.lay.focused_node.get()).map(|n| n.raw()) else {
            return false;
        };
        if !self.focused_is_text_control(id) {
            return false;
        }
        if self.is_editing_host(id, focused) {
            let letter = match command {
                EditCommand::Copy => "c",
                EditCommand::Cut => "x",
                EditCommand::Paste => "v",
                EditCommand::SelectAll => "a",
                EditCommand::Undo => "z",
                _ => return false,
            };
            return self.editable_key(id, focused, 0, letter, true);
        }
        self.user_edit_command(id, focused, command);
        true
    }
}

/// Where the renderer draws a text control's caret (`draw_text_input`):
/// after the drawn advances of the first `pos` characters of the caret's
/// line (the command's value: a password's bullets), from where the text
/// starts, one line of text high. The line height is the font size times
/// 1.2, the renderer's seat; close enough for an IME's candidate window,
/// which is all this is for.
///
/// Best effort (#918 R1 nit 8): it ignores the field's own horizontal or
/// `<textarea>` scroll, `text-align` and page zoom, so the window can sit
/// off the caret in those fields.
#[allow(clippy::too_many_arguments)]
fn control_caret(
    rect: rustkit_layout::Rect,
    value: &str,
    pos: usize,
    font_size: f32,
    border_width: f32,
    padding: [f32; 4],
    font_family: &str,
    font_weight: u16,
    color: rustkit_css::Color,
    spacing: rustkit_layout::forms::TextInputSpacing,
) -> TextInputCaret {
    // IME-CARET-ONE-RUN: the run paint draws (`text_control_run`: spacing,
    // transform, paint's faces), from the x paint starts at, summed from
    // the caret's line start to the caret, so the candidate window opens
    // at the drawn caret.
    let text_x = rustkit_renderer::text_control_origin_x(rect, border_width, padding);
    let (_, starts, advances) =
        rustkit_renderer::text_control_run(value, spacing, text_x, color, font_size, font_family, font_weight);
    let pos = pos.min(starts.len() - 1);
    let line_start = value.chars().take(pos).collect::<Vec<_>>().iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
    let line = value.chars().take(pos).filter(|&c| c == '\n').count() as f32;
    let drawn = |i: usize| starts[i].min(advances.len());
    let width: f32 = advances[drawn(line_start)..drawn(pos).max(drawn(line_start))].iter().sum();
    let height = font_size * 1.2;
    TextInputCaret {
        x: text_x + width,
        y: rect.y + border_width + padding[0] + line * height,
        height,
    }
}

/// The system clipboard as the engine's [`rustkit_dom::clipboard::Clipboard`]:
/// macOS `NSPasteboard`'s general pasteboard, plain text (CH2.E3), and on
/// Windows the Windows clipboard's text. On another OS, an in-memory
/// clipboard.
pub(crate) fn system_clipboard() -> rustkit_dom::clipboard::SharedClipboard {
    #[cfg(target_os = "macos")]
    {
        std::rc::Rc::new(Pasteboard)
    }
    #[cfg(target_os = "windows")]
    {
        std::rc::Rc::new(WindowsClipboard)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        rustkit_dom::clipboard::MemoryClipboard::shared()
    }
}

/// The Windows clipboard's text (`CF_UNICODETEXT`). The clipboard is the whole machine's and one
/// thread at a time has it open, so each call opens it, does one thing and closes it; any thread
/// may call, and every engine in the process (one a tab, on the content thread) shares it. Lines
/// end with CR LF there ("Standard Clipboard Formats": "Each line ends with a carriage
/// return/linefeed (CR-LF) combination") and with LF in the engine.
#[cfg(target_os = "windows")]
struct WindowsClipboard;

/// The clipboard, open on this thread until dropped.
#[cfg(target_os = "windows")]
struct OpenWindowsClipboard;

#[cfg(target_os = "windows")]
impl OpenWindowsClipboard {
    /// Another program may have the clipboard open for a moment: try for about a quarter of a
    /// second, then give up (the copy or paste does nothing).
    fn open() -> Option<Self> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::DataExchange::OpenClipboard;
        for _ in 0..50 {
            // SAFETY: the clipboard may be opened with no owner window; `Drop` closes it on this thread.
            if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }
}

#[cfg(target_os = "windows")]
impl Drop for OpenWindowsClipboard {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard in `open`.
        unsafe {
            let _ = windows::Win32::System::DataExchange::CloseClipboard();
        }
    }
}

#[cfg(target_os = "windows")]
impl WindowsClipboard {
    /// `CF_UNICODETEXT`: UTF-16 text ending in a zero unit.
    const TEXT: u32 = 13;
}

#[cfg(target_os = "windows")]
impl rustkit_dom::clipboard::Clipboard for WindowsClipboard {
    fn read_text(&self) -> Option<String> {
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::DataExchange::GetClipboardData;
        use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
        let _open = OpenWindowsClipboard::open()?;
        // SAFETY: the clipboard is open on this thread, so the handle it gives stays valid until it
        // is closed. The memory is locked while it is read, and `GlobalSize` bounds the read.
        unsafe {
            let memory = HGLOBAL(GetClipboardData(Self::TEXT).ok()?.0);
            let start = GlobalLock(memory) as *const u16;
            if start.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(start, GlobalSize(memory) / 2);
            let len = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..len]);
            let _ = GlobalUnlock(memory);
            Some(text.replace("\r\n", "\n"))
        }
    }

    fn write_text(&self, text: &str) {
        use windows::Win32::Foundation::{GlobalFree, HANDLE};
        use windows::Win32::System::DataExchange::{EmptyClipboard, SetClipboardData};
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        // CR LF line ends: an LF with no CR before it gains one.
        let mut units: Vec<u16> = Vec::with_capacity(text.len() + 1);
        for unit in text.encode_utf16() {
            if unit == 0x0A && units.last() != Some(&0x0D) {
                units.push(0x0D);
            }
            units.push(unit);
        }
        units.push(0);
        let Some(_open) = OpenWindowsClipboard::open() else { return };
        // SAFETY: the clipboard is open on this thread. The memory is this function's until
        // `SetClipboardData` takes it (it is freed here if that fails), and it is as long as `units`.
        unsafe {
            let _ = EmptyClipboard();
            let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2) else { return };
            let start = GlobalLock(memory) as *mut u16;
            if start.is_null() {
                let _ = GlobalFree(memory);
                return;
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), start, units.len());
            let _ = GlobalUnlock(memory);
            if SetClipboardData(Self::TEXT, HANDLE(memory.0)).is_err() {
                let _ = GlobalFree(memory);
            }
        }
    }
}

/// The general pasteboard's plain text. `NSPasteboard` may be used from
/// any thread; the page's engine runs on the content thread.
#[cfg(target_os = "macos")]
struct Pasteboard;

#[cfg(target_os = "macos")]
impl Pasteboard {
    /// `NSPasteboardTypeString`.
    fn string_type() -> cocoa::base::id {
        use cocoa::foundation::NSString;
        use objc::{msg_send, sel, sel_impl};
        unsafe {
            let s = NSString::alloc(cocoa::base::nil).init_str("public.utf8-plain-text");
            msg_send![s, autorelease]
        }
    }
}

#[cfg(target_os = "macos")]
impl rustkit_dom::clipboard::Clipboard for Pasteboard {
    fn read_text(&self) -> Option<String> {
        use cocoa::base::{id, nil};
        use objc::{class, msg_send, sel, sel_impl};
        unsafe {
            let pool: id = msg_send![class!(NSAutoreleasePool), new];
            let board: id = msg_send![class!(NSPasteboard), generalPasteboard];
            let string: id = msg_send![board, stringForType: Self::string_type()];
            let text = if string == nil {
                None
            } else {
                let utf8: *const std::os::raw::c_char = msg_send![string, UTF8String];
                (!utf8.is_null()).then(|| std::ffi::CStr::from_ptr(utf8).to_string_lossy().into_owned())
            };
            let _: () = msg_send![pool, drain];
            text
        }
    }

    fn write_text(&self, text: &str) {
        use cocoa::base::id;
        use cocoa::foundation::NSString;
        use objc::{class, msg_send, sel, sel_impl};
        unsafe {
            let pool: id = msg_send![class!(NSAutoreleasePool), new];
            let board: id = msg_send![class!(NSPasteboard), generalPasteboard];
            let _: isize = msg_send![board, clearContents];
            let string: id = NSString::alloc(cocoa::base::nil).init_str(text);
            let string: id = msg_send![string, autorelease];
            let _: bool = msg_send![board, setString: string forType: Self::string_type()];
            let _: () = msg_send![pool, drain];
        }
    }
}
