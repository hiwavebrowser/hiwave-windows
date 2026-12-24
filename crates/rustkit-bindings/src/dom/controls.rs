use super::{DomHost, INDETERMINATE_KEY_BIT};
use crate::{DomDirty, MutationKind, MutationRecord};
use rustkit_js::JsValue;

/// The `MutationLog` record of a control value (`attr` `None`) or
/// checkedness (`checked`) write.
pub(super) fn control_record(node: usize, attr: Option<&str>) -> MutationRecord {
    MutationRecord {
        node,
        kind: MutationKind::FormValue,
        attr: attr.map(str::to_string),
        old: None,
        child: None,
        gap: None,
    }
}

/// `value(gen, id[, v])`: a text control's value (HTML §4.10.5.4, value
/// mode "value"). With `v` a string, sets it; with `v` null, resets the
/// control to its default (form reset). Answers the value, or null when
/// the node is stale or not an `<input>`/`<textarea>`. A write marks
/// `Layout`: the engine repaints the control from its edit state.
pub(super) fn control_value(host: &mut DomHost, args: &[JsValue]) -> (JsValue, DomDirty) {
    let Some(node) = host.node(args) else {
        return (JsValue::Null, DomDirty::Clean);
    };
    let textarea = match node.tag_name() {
        Some(t) if t.eq_ignore_ascii_case("textarea") => true,
        Some(t) if t.eq_ignore_ascii_case("input") => false,
        _ => return (JsValue::Null, DomDirty::Clean),
    };
    let default = || {
        if textarea {
            node.text_content()
        } else {
            node.get_attribute("value").unwrap_or("").to_string()
        }
    };
    let raw = node.id.raw();
    let value = match args.get(2) {
        Some(JsValue::String(v)) => {
            // The value sanitization algorithms: a text input drops line
            // breaks; a textarea normalizes them to LF.
            let v = if textarea {
                v.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                v.chars().filter(|c| !matches!(c, '\r' | '\n')).collect()
            };
            host.values.insert(raw, v.clone());
            v
        }
        Some(JsValue::Null) => {
            host.values.remove(&raw);
            default()
        }
        _ => {
            let v = host.values.get(&raw).cloned().unwrap_or_else(default);
            return (JsValue::String(v), DomDirty::Clean);
        }
    };
    host.value_writes.push((raw, value.clone()));
    (JsValue::String(value), DomDirty::Layout)
}

/// `checked(gen, id, v)`: an input's checkedness (HTML §4.10.5.4) became
/// `v`, or with `v` null follows its `checked` attribute again (form
/// reset). Script keeps the state; this tells the engine, which styles
/// (`:checked`) and paints the control from it.
pub(super) fn control_checked(host: &mut DomHost, args: &[JsValue]) -> DomDirty {
    let Some(node) = host.node(args) else {
        return DomDirty::Clean;
    };
    let state = match args.get(2) {
        Some(JsValue::Boolean(checked)) => Some(*checked),
        _ => None,
    };
    host.checked_writes.push((node.id.raw(), state));
    match state {
        Some(checked) => host.checked.insert(node.id.raw(), checked),
        None => host.checked.remove(&node.id.raw()),
    };
    DomDirty::Style
}

/// `indeterminate(gen, id, v)`: a checkbox's `indeterminate` property became `v` (HTML §4.10.5.1.15). Script keeps
/// the state. The engine takes it with the checkedness writes, under [`INDETERMINATE_KEY_BIT`] so one side table
/// (its fingerprint, snapshots and per-document clear) carries both.
pub(super) fn control_indeterminate(host: &mut DomHost, args: &[JsValue]) -> DomDirty {
    let Some(node) = host.node(args) else {
        return DomDirty::Clean;
    };
    let on = matches!(args.get(2), Some(JsValue::Boolean(true)));
    host.checked_writes.push((node.id.raw() | INDETERMINATE_KEY_BIT, Some(on)));
    // Script queries (`matches`, `querySelector`) read the same table.
    host.checked.insert(node.id.raw() | INDETERMINATE_KEY_BIT, on);
    DomDirty::Style
}

/// `submit(gen, form, submitter)`: the form's `submit` event ran and no
/// listener cancelled it. The engine builds the submission and navigates.
pub(super) fn form_submit(host: &mut DomHost, args: &[JsValue], frames: Vec<rustkit_js::ScriptFrame>) {
    let Some(form) = host.node(args) else {
        return;
    };
    let submitter = host.node_at(args, 2).map(|n| n.id.raw());
    host.submit_requests.push((form.id.raw(), submitter));
    host.submit_frames.push(frames);
}
