//! WINDOW-OPEN: the host side of `window.open`, and of links and forms that target
//! another browsing context (web_history.js). Script asks for a new tab here; the
//! engine takes the requests (`DomBindings::take_open_requests`) and the embedder
//! opens each one as a tab.
//!
//! A popup needs transient user activation, and opening one consumes it: one popup per
//! click, as Chrome 148 does (`tools/parity_oracle/window_open_cases.json`). Without
//! activation the request is blocked and only noted, for the log.

use std::cell::RefCell;
use std::rc::Rc;

use rustkit_js::{JsError, JsRuntime, JsValue, ScriptFrame};

use crate::dom::editing::EditContext;

/// A tab script asked to open ([`crate::DomBindings::take_open_requests`]).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenRequest {
    /// The absolute URL to open (`about:blank` for `window.open('')`).
    pub url: String,
    /// The new page gets this one as its `window.opener` (not for `noopener`,
    /// `noreferrer`, a `_blank` link without `rel=opener`, or a form).
    pub opener: bool,
    /// What asked: `open`, `link` or `form`.
    pub kind: String,
    /// The page's innermost frames when it asked, innermost first.
    pub frames: Vec<ScriptFrame>,
}

/// The requests not yet taken, by the id `window.open`'s handle holds, and the blocked
/// popups' URLs.
#[derive(Default)]
pub(crate) struct OpenState {
    next_id: u32,
    pending: Vec<(u32, OpenRequest)>,
    blocked: Vec<String>,
}

impl OpenState {
    /// Queue a request with no handle (the engine's own: a person's click, a form).
    pub(crate) fn push(&mut self, request: OpenRequest) {
        self.next_id += 1;
        let id = self.next_id;
        self.pending.push((id, request));
    }

    pub(crate) fn note_blocked(&mut self, url: &str) {
        self.blocked.push(url.to_string());
    }

    /// The requests and blocked popups since the last take; a new document's page
    /// starts with none.
    pub(crate) fn take(&mut self) -> (Vec<OpenRequest>, Vec<String>) {
        (
            std::mem::take(&mut self.pending).into_iter().map(|(_, r)| r).collect(),
            std::mem::take(&mut self.blocked),
        )
    }
}

pub(crate) type SharedOpen = Rc<RefCell<OpenState>>;

fn string(args: &[JsValue], i: usize) -> Option<String> {
    match args.get(i) {
        Some(JsValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn id(args: &[JsValue]) -> Option<u32> {
    match args.first() {
        Some(JsValue::Number(n)) if *n >= 0.0 => Some(*n as u32),
        _ => None,
    }
}

/// `__rustkit_open_activation()`: whether the page has transient user activation, which
/// it then no longer has (a popup consumes it). `__rustkit_open_request(url, opener,
/// kind)`: queue a tab, its id back. `__rustkit_open_retarget(id, url)` and
/// `__rustkit_open_withdraw(id)`: change or drop a request not yet taken (the handle's
/// `location` and `close()`). `__rustkit_open_blocked(url)`: a popup without activation.
pub(crate) fn install(runtime: &mut JsRuntime, store: &SharedOpen, edit: &Rc<EditContext>) -> Result<(), JsError> {
    let e = edit.clone();
    runtime.register_host_function(
        "__rustkit_open_activation",
        0,
        Box::new(move |_| {
            let had = e.has_activation();
            e.activation_until.set(None);
            JsValue::Boolean(had)
        }),
    )?;
    let s = store.clone();
    runtime.register_host_function_with_stack(
        "__rustkit_open_request",
        3,
        Box::new(move |args, frames| {
            let Some(url) = string(args, 0) else { return JsValue::Null };
            let opener = matches!(args.get(1), Some(JsValue::Boolean(true)));
            let kind = string(args, 2).unwrap_or_else(|| "open".into());
            let mut state = s.borrow_mut();
            state.next_id += 1;
            let id = state.next_id;
            state.pending.push((id, OpenRequest { url, opener, kind, frames }));
            JsValue::Number(id as f64)
        }),
    )?;
    let s = store.clone();
    runtime.register_host_function(
        "__rustkit_open_retarget",
        2,
        Box::new(move |args| {
            if let (Some(id), Some(url)) = (id(args), string(args, 1)) {
                if let Some((_, r)) = s.borrow_mut().pending.iter_mut().find(|(i, _)| *i == id) {
                    r.url = url;
                    return JsValue::Boolean(true);
                }
            }
            JsValue::Boolean(false)
        }),
    )?;
    let s = store.clone();
    runtime.register_host_function(
        "__rustkit_open_withdraw",
        1,
        Box::new(move |args| {
            if let Some(id) = id(args) {
                s.borrow_mut().pending.retain(|(i, _)| *i != id);
            }
            JsValue::Undefined
        }),
    )?;
    let s = store.clone();
    runtime.register_host_function(
        "__rustkit_open_blocked",
        1,
        Box::new(move |args| {
            if let Some(url) = string(args, 0) {
                s.borrow_mut().blocked.push(url);
            }
            JsValue::Undefined
        }),
    )?;
    Ok(())
}
