//! `window.alert`, `confirm` and `prompt` (DIALOGS-ALERT-CONFIRM-PROMPT):
//! `web_dialogs.js` asks the runtime's modal handler
//! ([`JsRuntime::set_modal_handler`]), which hands the request to the
//! embedder's [`DialogHandler`] and blocks until it answers. The wait is
//! outside the script budget, as a synchronous request's is.
//!
//! Not shown (and answered as cancelled: confirm false, prompt null) when
//! the embedder set no handler, or while the document is being unloaded
//! ([`crate::DomBindings::set_unloading`]; HTML §8.8.1, "cannot show simple
//! dialogs").

use std::cell::Cell;
use std::rc::Rc;

use rustkit_js::{JsError, JsRuntime};
use serde::Deserialize;

/// Which dialog the page asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

/// One dialog a document asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogRequest {
    pub kind: DialogKind,
    /// The message, as the page gave it (`String()`ed; "" when omitted).
    pub message: String,
    /// A prompt's default text ("" when omitted, and for the others).
    pub default: String,
    /// The asking document's origin, as the embedder gave it (never what
    /// the page says it is): "null" for an opaque one.
    pub origin: String,
    /// Whether a frame asked, rather than the top-level document.
    pub frame: bool,
}

/// How a dialog was closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAnswer {
    /// OK: a prompt returns its default text.
    Accept,
    /// OK with this text in a prompt's field.
    AcceptWith(String),
    /// Cancel, or the dialog was not shown.
    Dismiss,
}

/// What the embedder shows a dialog with: called on the page's thread, and
/// the page's script waits for its answer.
pub type DialogHandler = Rc<dyn Fn(&DialogRequest) -> DialogAnswer>;

#[derive(Deserialize)]
struct Wire {
    kind: DialogKind,
    message: String,
    value: String,
    frame: bool,
}

/// Install `web_dialogs.js` in `runtime`'s current realm.
pub(crate) fn install(runtime: &mut JsRuntime) -> Result<(), JsError> {
    runtime
        .install_with_host(include_str!("web_dialogs.js"))
        .map(|_| ())
}

/// The runtime's modal handler for `handler` (`None`: dialogs are not
/// shown), with `unloading` (> 0: not shown either).
pub(crate) fn modal_handler(
    handler: Option<DialogHandler>,
    unloading: Rc<Cell<u32>>,
) -> Rc<dyn Fn(&str, &str) -> String> {
    Rc::new(move |origin: &str, json: &str| {
        let Ok(wire) = serde_json::from_str::<Wire>(json) else {
            return "null".to_string();
        };
        let request = DialogRequest {
            kind: wire.kind,
            message: wire.message,
            default: wire.value,
            origin: origin.to_string(),
            frame: wire.frame,
        };
        let answer = match &handler {
            Some(_) if unloading.get() > 0 => {
                tracing::info!(kind = ?request.kind, "Dialog not shown: the document is unloading");
                DialogAnswer::Dismiss
            }
            Some(handler) => handler(&request),
            None => {
                tracing::info!(kind = ?request.kind, message_len = request.message.len(), "Dialog not shown: no dialog handler");
                DialogAnswer::Dismiss
            }
        };
        match answer {
            DialogAnswer::Accept => serde_json::to_string(&request.default),
            DialogAnswer::AcceptWith(text) => serde_json::to_string(&text),
            DialogAnswer::Dismiss => Ok("null".to_string()),
        }
        .unwrap_or_else(|_| "null".to_string())
    })
}
