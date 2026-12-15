//! window.alert, confirm and prompt (DIALOGS-ALERT-CONFIRM-PROMPT), against
//! the pinned Chrome's answers (CfT 148.0.7778.216,
//! `tools/parity_oracle/dialog_cases.{mjs,json}`): what each returns for
//! each way it is closed, the messages it shows, that the page waits for it
//! outside the script budget, and that none is shown while the document is
//! unloading. A test handler answers each dialog from a list and records
//! what it was asked; no dialog is shown. Run by `cargo test -p
//! rustkit-bindings web_dialogs`.

use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;

/// A dialog handler that answers from `answers` in order (then dismisses)
/// and records each request.
struct Script {
    answers: RefCell<VecDeque<DialogAnswer>>,
    seen: RefCell<Vec<DialogRequest>>,
}

fn answering(answers: Vec<DialogAnswer>) -> (Rc<Script>, DialogHandler) {
    let script = Rc::new(Script {
        answers: RefCell::new(answers.into()),
        seen: RefCell::new(Vec::new()),
    });
    let s = script.clone();
    let handler: DialogHandler = Rc::new(move |request: &DialogRequest| {
        s.seen.borrow_mut().push(request.clone());
        s.answers
            .borrow_mut()
            .pop_front()
            .unwrap_or(DialogAnswer::Dismiss)
    });
    (script, handler)
}

fn page() -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    let doc = Rc::new(Document::parse_html("<html><head></head><body></body></html>").unwrap());
    b.set_document(doc).unwrap();
    b.set_location(&url::Url::parse("http://127.0.0.1:8000/case").unwrap())
        .unwrap();
    b
}

fn eval(b: &DomBindings, script: &str) -> String {
    match b
        .evaluate(script)
        .unwrap_or_else(|e| panic!("{script}: {e}"))
    {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    }
}

/// `script`'s answer with a handler answering `answers`, and what it was asked
/// (`kind:message`, with `=default` for a prompt, as dialog_cases.mjs prints them).
fn run(script: &str, answers: Vec<DialogAnswer>) -> (String, Vec<String>) {
    let b = page();
    let (seen, handler) = answering(answers);
    b.set_dialog_handler(Some(handler));
    let got = eval(&b, script);
    let asked = seen
        .seen
        .borrow()
        .iter()
        .map(|r| {
            let kind = format!("{:?}", r.kind).to_lowercase();
            if r.kind == DialogKind::Prompt {
                format!("{kind}:{}={}", r.message, r.default)
            } else {
                format!("{kind}:{}", r.message)
            }
        })
        .collect();
    (got, asked)
}

/// Chrome's `confirm accepted` / `confirm dismissed`: true / false.
#[test]
fn confirm_answers_true_for_ok_and_false_for_cancel() {
    assert_eq!(
        run("String(confirm('sure?'))", vec![DialogAnswer::Accept]),
        ("true".into(), vec!["confirm:sure?".into()])
    );
    assert_eq!(
        run("String(confirm('sure?'))", vec![DialogAnswer::Dismiss]),
        ("false".into(), vec!["confirm:sure?".into()])
    );
}

/// Chrome's prompt rows: the field's text, "" for an emptied field, null for
/// Cancel; OK on an untouched field gives its default.
#[test]
fn prompt_answers_the_text_or_null() {
    let p = "JSON.stringify(prompt('name?','d'))";
    assert_eq!(
        run(p, vec![DialogAnswer::AcceptWith("hi".into())]),
        ("\"hi\"".into(), vec!["prompt:name?=d".into()])
    );
    assert_eq!(
        run(p, vec![DialogAnswer::AcceptWith(String::new())]).0,
        "\"\""
    );
    assert_eq!(run(p, vec![DialogAnswer::Accept]).0, "\"d\"");
    assert_eq!(run(p, vec![DialogAnswer::Dismiss]).0, "null");
    assert_eq!(
        run(
            "JSON.stringify(prompt('name?'))",
            vec![DialogAnswer::Accept]
        ),
        ("\"\"".into(), vec!["prompt:name?=".into()])
    );
}

/// Chrome's `alert returns undefined` and `messages are strings`.
#[test]
fn alert_returns_undefined_and_messages_are_strings() {
    assert_eq!(
        run("typeof alert('hi')", vec![DialogAnswer::Accept]),
        ("undefined".into(), vec!["alert:hi".into()])
    );
    let (got, asked) = run(
        "alert(123); alert({}); confirm(); prompt(undefined, undefined); alert(null); 'done'",
        vec![DialogAnswer::Accept; 5],
    );
    assert_eq!(got, "done");
    assert_eq!(
        asked,
        [
            "alert:123",
            "alert:[object Object]",
            "confirm:",
            "prompt:=",
            "alert:null"
        ]
    );
}

/// The three are the Window's own methods, as in Chrome: named, length 0.
#[test]
fn the_methods_are_the_windows() {
    let b = page();
    assert_eq!(
        eval(&b, "[alert, confirm, prompt].map(function (f) { return f.name + f.length + (window.hasOwnProperty(f.name)); }).join(',')"),
        "alert0true,confirm0true,prompt0true"
    );
}

/// With no handler (headless capture), nothing is shown: confirm is false
/// and prompt null, as for a dialog Chrome does not show.
#[test]
fn without_a_handler_no_dialog_is_shown() {
    let b = page();
    assert_eq!(
        eval(
            &b,
            "[confirm('x'), JSON.stringify(prompt('p', 'd')), typeof alert('a')].join(',')"
        ),
        "false,null,undefined"
    );
}

/// Chrome's `dialogs in beforeunload, pagehide and unload`: none is shown
/// while the document is unloading, each answered as cancelled.
#[test]
fn no_dialog_is_shown_while_the_document_unloads() {
    let b = page();
    let (seen, handler) = answering(vec![DialogAnswer::Accept; 3]);
    b.set_dialog_handler(Some(handler));
    b.set_unloading(true);
    assert_eq!(
        eval(
            &b,
            "[confirm('bu'), JSON.stringify(prompt('ph', 'd')), typeof alert('un')].join(',')"
        ),
        "false,null,undefined"
    );
    assert!(
        seen.seen.borrow().is_empty(),
        "shown while unloading: {:?}",
        seen.seen.borrow()
    );
    b.set_unloading(false);
    assert_eq!(eval(&b, "String(confirm('after'))"), "true");
}

/// The request carries the origin the embedder gave the document, not what
/// the page says it is, and whether a frame asked.
#[test]
fn the_request_carries_the_documents_origin() {
    let b = page();
    let (seen, handler) = answering(vec![]);
    b.set_dialog_handler(Some(handler));
    eval(&b, "try { Object.defineProperty(location, 'origin', { value: 'https://bank.example' }); } catch (e) {} alert('x'); ''");
    let seen = seen.seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (seen[0].origin.as_str(), seen[0].frame),
        ("http://127.0.0.1:8000", false)
    );
}

/// The page waits for the dialog, and the wait is not script: a dialog open
/// past the script budget does not stop the script after it.
#[test]
fn the_wait_is_outside_the_script_budget() {
    let b = page();
    let handler: DialogHandler = Rc::new(|_: &DialogRequest| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        DialogAnswer::Accept
    });
    b.set_dialog_handler(Some(handler));
    b.set_execution_deadline(Some(
        std::time::Instant::now() + std::time::Duration::from_millis(150),
    ));
    let got = b.evaluate("var r = confirm('wait'); document.body.setAttribute('data-r', String(r)); document.body.getAttribute('data-r')");
    b.set_execution_deadline(None);
    assert!(
        matches!(got, Ok(JsValue::String(ref s)) if s == "true"),
        "the script was stopped after the dialog: {got:?}"
    );
}
