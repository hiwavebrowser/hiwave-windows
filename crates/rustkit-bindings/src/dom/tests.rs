use crate::{DomBindings, DomDirty, MutationKind};
use rustkit_dom::Document;
use rustkit_js::{JsRuntime, JsValue};
use std::rc::Rc;

const PAGE: &str = r#"<!DOCTYPE html><html><head><title>T</title></head>
<body><div id="main" class="box"><p class="x">Hello, <b>world</b>!</p><!--c--><p class="x">Two</p></div>
<p id="outside" class="x">Out</p></body></html>"#;

fn bound(html: &str) -> (DomBindings, Rc<Document>) {
    let bindings = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    let document = Rc::new(Document::parse_html(html).unwrap());
    bindings.set_document(document.clone()).unwrap();
    (bindings, document)
}

fn eval_string(bindings: &DomBindings, script: &str) -> String {
    match bindings.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        other => panic!("{script} evaluated to {other:?}"),
    }
}

#[test]
fn clone_node_copies_into_fresh_detached_nodes() {
    let (b, doc) = bound(PAGE);
    assert_eq!(
        eval_string(
            &b,
            "var m = document.getElementById('main'), s = m.cloneNode(), d = m.cloneNode(true); \
             var t = m.firstChild.firstChild.cloneNode(); \
             [s.parentNode === null, s.childNodes.length, s.className, s.id, \
              d.childNodes.length, d.textContent, d.firstChild !== m.firstChild, \
              d.firstChild.className, d.innerHTML === m.innerHTML, \
              t.data, t.parentNode === null, document.getElementById('main') === m, \
              document.querySelectorAll('.box').length].join('|')"
        ),
        "true|0|box|main|3|Hello, world!Two|true|x|true|Hello, |true|true|1"
    );
    assert_eq!(
        b.take_dirty(),
        DomDirty::Clean,
        "a detached clone marks nothing"
    );
    assert_eq!(
        eval_string(
            &b,
            "document.body.appendChild(d); \
             var r = [document.querySelectorAll('.box').length]; \
             try { document.cloneNode(); } catch (e) { r.push(e.name); } r.join('|')"
        ),
        "2|NotSupportedError"
    );
    assert_eq!(b.take_dirty(), DomDirty::Style);
    // The clone is in the Rust tree the cascade reads.
    let body = doc.body().unwrap();
    assert_eq!(
        body.last_child().unwrap().text_content(),
        "Hello, world!Two"
    );
}

#[test]
fn attribute_names_and_node_equality() {
    let (b, _) = bound(PAGE);
    assert_eq!(
        eval_string(
            &b,
            "var m = document.getElementById('main'), r = []; m.setAttribute('data-z', '1'); \
             var i = document.createElement('i'); \
             r.push(m.getAttributeNames().join(','), i.getAttributeNames().length, \
                    i.hasAttributes(), m.hasAttributes()); \
             var ps = document.querySelectorAll('.x'), c = m.cloneNode(true); \
             r.push(ps[0].isEqualNode(ps[1]), c.isEqualNode(m), m.isEqualNode(null), \
                    m.isSameNode(m), c.isSameNode(m)); \
             c.lastChild.textContent = 'Changed'; r.push(c.isEqualNode(m)); \
             var x = document.createElement('a'), y = document.createElement('a'); \
             x.setAttribute('p', '1'); x.setAttribute('q', '2'); \
             y.setAttribute('q', '2'); y.setAttribute('p', '1'); r.push(x.isEqualNode(y)); \
             y.setAttribute('p', '3'); r.push(x.isEqualNode(y)); \
             try { m.isEqualNode({}); } catch (e) { r.push(e.name); } \
             r.join('|')"
        ),
        "id,class,data-z|0|false|true|false|true|false|true|false|false|true|false|TypeError"
    );
}

#[test]
fn compare_document_position_orders_nodes() {
    let (b, _) = bound(PAGE);
    assert_eq!(
        eval_string(
            &b,
            "var m = document.getElementById('main'), o = document.getElementById('outside'), \
                 w = document.querySelector('b'); \
             [m.compareDocumentPosition(o), o.compareDocumentPosition(m), \
              m.compareDocumentPosition(w), w.compareDocumentPosition(m), \
              m.compareDocumentPosition(m), document.compareDocumentPosition(w), \
              Node.DOCUMENT_POSITION_FOLLOWING, m.DOCUMENT_POSITION_CONTAINED_BY].join('|')"
        ),
        "4|2|20|10|0|20|4|16"
    );
    // Disconnected nodes: flagged, and ordered one way consistently.
    assert_eq!(
        eval_string(
            &b,
            "var x = document.createElement('x'), p = m.compareDocumentPosition(x), \
                 q = x.compareDocumentPosition(m); \
             [p & 33, q & 33, (p & 6) + (q & 6)].join('|')"
        ),
        "33|33|6"
    );
}

#[test]
fn normalize_merges_adjacent_text_and_drops_empty_text() {
    let (b, _) = bound(PAGE);
    assert_eq!(
        eval_string(
            &b,
            "var m = document.getElementById('main'); m.textContent = ''; \
             ['a', '', 'b'].forEach(function (s) { m.appendChild(document.createTextNode(s)); }); \
             var i = document.createElement('i'); i.appendChild(document.createTextNode('')); \
             m.appendChild(i); m.appendChild(document.createTextNode('c')); \
             var first = m.firstChild; m.normalize(); \
             [m.childNodes.length, m.firstChild === first, first.data, \
              i.childNodes.length, m.lastChild.data].join('|')"
        ),
        "3|true|ab|0|c"
    );
}

#[test]
fn insert_adjacent_html_element_and_text() {
    let (b, doc) = bound(PAGE);
    assert_eq!(
        eval_string(
            &b,
            "var m = document.getElementById('main'), r = []; \
             m.insertAdjacentHTML('beforebegin', '<h1 id=h>T</h1>'); \
             m.insertAdjacentHTML('afterBegin', '<span>s1</span><span>s2</span>'); \
             m.insertAdjacentHTML('beforeend', 'end<em>!</em>'); \
             m.insertAdjacentHTML('afterend', '<hr id=r>'); \
             r.push(m.previousSibling.id, m.firstChild.textContent, \
                    m.firstChild.nextSibling.textContent, m.lastChild.tagName, \
                    m.lastChild.previousSibling.data, m.nextSibling.id); \
             var e = document.createElement('u'), d = document.createElement('div'); \
             r.push(m.insertAdjacentElement('afterend', e) === e, m.nextSibling === e, \
                    d.insertAdjacentElement('beforebegin', e) === null, \
                    e.parentNode === document.body); \
             m.insertAdjacentText('afterbegin', 'txt'); r.push(m.firstChild.data); \
             try { m.insertAdjacentHTML('middle', 'x'); } catch (x) { r.push(x.name); } \
             try { document.documentElement.insertAdjacentHTML('beforebegin', 'x'); } \
             catch (x) { r.push(x.name); } \
             try { d.insertAdjacentHTML('afterend', 'x'); } catch (x) { r.push(x.name); } \
             try { m.insertAdjacentElement('beforeend', 'str'); } catch (x) { r.push(x.name); } \
             document.documentElement.insertAdjacentHTML('beforeend', '<p id=late>L</p>'); \
             r.push(document.getElementById('late').parentNode === document.documentElement); \
             r.join('|')"
        ),
        "h|s1|s2|EM|end|r|true|true|true|true|txt|\
         SyntaxError|NoModificationAllowedError|NoModificationAllowedError|TypeError|true"
    );
    assert_eq!(b.take_dirty(), DomDirty::Style);
    assert_eq!(
        doc.get_element_by_id("main").unwrap().text_content(),
        "txts1s2Hello, world!Twoend!"
    );
}

const FORM: &str = r#"<!DOCTYPE html><html><body><form id="f">
<input id="i" value="ab"><textarea id="t">hi</textarea><input id="c" type="checkbox">
<input id="h" type="HIDDEN" value="hv"><button id="b">Go</button></form></body></html>"#;

#[test]
fn text_control_value_is_a_dirty_value_the_engine_is_told_about() {
    let (b, doc) = bound(FORM);
    let raw = |id: &str| doc.get_element_by_id(id).unwrap().id.raw();
    assert_eq!(
        eval_string(
            &b,
            "var i = document.getElementById('i'), t = document.getElementById('t'), r = []; \
             r.push(i instanceof HTMLInputElement, t instanceof HTMLTextAreaElement, \
                    document.getElementById('f') instanceof HTMLFormElement, \
                    i.value, i.defaultValue, i.type, t.value, t.defaultValue, t.type); \
             i.value = 'x\\ny'; t.value = 'a\\r\\nb'; \
             r.push(i.value, i.getAttribute('value'), t.value, t.textLength, t.textContent); \
             r.join('|')"
        ),
        "true|true|true|ab|ab|text|hi|hi|textarea|xy|ab|a\nb|3|hi"
    );
    assert_eq!(b.take_dirty(), DomDirty::Layout, "a value write repaints");
    assert_eq!(
        b.take_value_writes(),
        vec![(raw("i"), "xy".to_string()), (raw("t"), "a\nb".to_string())]
    );
    assert!(b.take_value_writes().is_empty());
    assert_eq!(
        doc.get_element_by_id("i").unwrap().get_attribute("value"),
        Some("ab"),
        "the value attribute is the default, not the value"
    );
}

#[test]
fn other_input_modes_and_reflected_control_attributes() {
    let (b, _doc) = bound(FORM);
    assert_eq!(
        eval_string(
            &b,
            "var c = document.getElementById('c'), h = document.getElementById('h'), r = []; \
             r.push(c.value, h.type, h.value); c.value = 'yes'; h.value = 'hw'; \
             r.push(c.getAttribute('value'), h.getAttribute('value')); \
             var i = document.getElementById('i'); i.disabled = true; i.readOnly = true; \
             i.name = 'q'; i.placeholder = 'p'; \
             r.push(i.getAttribute('disabled'), i.hasAttribute('readonly'), i.name, \
                    i.placeholder, i.required, i.form.id, document.body.value); \
             var f = document.getElementById('f'); \
             r.push(f.elements.length, f.elements[4].id, f.method); \
             i.focus(); i.blur(); r.join('|')"
        ),
        "on|hidden|hv|yes|hw||true|q|p|false|f||5|b|get"
    );
    assert!(
        b.take_value_writes().is_empty(),
        "attribute modes queue no value"
    );
}

#[test]
fn created_controls_are_rust_backed() {
    let (b, doc) = bound(FORM);
    assert_eq!(
        eval_string(
            &b,
            "var i = document.createElement('INPUT'), t = document.createElement('textarea'); \
             var f = document.createElement('form'); \
             f.appendChild(i); f.appendChild(t); document.body.appendChild(f); \
             i.id = 'made'; i.value = 'v'; \
             [i instanceof HTMLInputElement, t instanceof HTMLTextAreaElement, \
              f instanceof HTMLFormElement, i.parentNode === f, i.value, \
              document.querySelector('#made') === i].join('|')"
        ),
        "true|true|true|true|v|true"
    );
    assert!(doc.get_element_by_id("made").is_some());
}

#[test]
fn typed_text_reads_back_and_reset_or_navigate_drop_it() {
    let (b, doc) = bound(FORM);
    let i = doc.get_element_by_id("i").unwrap().id.raw();
    b.sync_control_value(i, "typed".to_string());
    assert_eq!(
        eval_string(&b, "document.getElementById('i').value"),
        "typed"
    );
    assert_eq!(
        b.take_dirty(),
        DomDirty::Clean,
        "a read or a sync marks nothing"
    );
    assert_eq!(
        eval_string(
            &b,
            "var f = document.getElementById('f'), n = 0; \
             f.addEventListener('reset', function () { n++; }); \
             document.getElementById('t').value = 'edited'; f.reset(); \
             [n, document.getElementById('i').value, document.getElementById('t').value].join('|')"
        ),
        "1|ab|hi"
    );
    assert_eq!(b.take_dirty(), DomDirty::Layout);
    let t = doc.get_element_by_id("t").unwrap().id.raw();
    assert_eq!(
        b.take_value_writes(),
        vec![
            (t, "edited".to_string()),
            (i, "ab".to_string()),
            (t, "hi".to_string())
        ],
        "reset repaints each text control's default, and only those"
    );

    // A new document starts with no dirty values, even at a reused NodeId.
    b.sync_control_value(i, "stale".to_string());
    b.set_document(Rc::new(Document::parse_html(FORM).unwrap()))
        .unwrap();
    assert_eq!(eval_string(&b, "document.getElementById('i').value"), "ab");
    assert!(b.take_value_writes().is_empty());
}

// The relayout cause log: each dirtying write is counted by kind and
// the first one names its node; a write that changes nothing is not.
#[test]
fn dirtying_writes_are_tallied_by_kind_with_the_first_node() {
    let (b, _doc) = bound(PAGE);
    assert!(b.take_script_mutations().is_empty());
    b.evaluate(
        "var m = document.getElementById('main'); \
         m.className = 'box';",
    )
    .unwrap();
    assert!(
        b.take_script_mutations().is_empty(),
        "an attribute set to its value is not a write"
    );
    b.evaluate(
        "var m = document.getElementById('main'); \
         m.setAttribute('data-x', '1'); \
         m.style.color = 'red'; \
         m.appendChild(document.createElement('span')); \
         document.getElementById('outside').textContent = 'changed'; \
         m.setAttribute('data-y', '2');",
    )
    .unwrap();
    let tally = b.take_script_mutations();
    assert_eq!(
        tally.first,
        Some((MutationKind::Attribute, "div#main".to_string()))
    );
    assert_eq!(tally.count(MutationKind::Attribute), 2);
    assert_eq!(tally.count(MutationKind::Style), 1);
    assert_eq!(tally.count(MutationKind::ChildList), 1);
    assert_eq!(tally.count(MutationKind::Text), 1);
    assert_eq!(tally.count(MutationKind::FormValue), 0);
    assert_eq!(tally.total(), 5);
    assert!(b.take_script_mutations().is_empty(), "taking resets it");
    // The dirty bucket is unchanged by the tally.
    assert_eq!(b.take_dirty(), DomDirty::Style);
}

/// #655 FormValue path: `.value` / `.checked` writes must tally as
/// `form_value` with the control's label, or W7-C mis-attributes Input
/// vs script_mutation. Reads must not increment the tally.
#[test]
fn form_value_writes_are_tallied_with_the_control_label() {
    let (b, _doc) = bound(FORM);
    assert!(b.take_script_mutations().is_empty());
    b.evaluate("var _ = document.getElementById('i').value;")
        .unwrap();
    assert!(
        b.take_script_mutations().is_empty(),
        "a value read is not a FormValue write"
    );

    b.evaluate("document.getElementById('i').value = 'typed';")
        .unwrap();
    let tally = b.take_script_mutations();
    assert_eq!(
        tally.first,
        Some((MutationKind::FormValue, "input#i".to_string()))
    );
    assert_eq!(tally.count(MutationKind::FormValue), 1);
    assert_eq!(tally.total(), 1);
    assert_eq!(b.take_dirty(), DomDirty::Layout);

    b.evaluate(
        "document.getElementById('c').checked = true; \
         document.getElementById('t').value = 'more';",
    )
    .unwrap();
    let tally = b.take_script_mutations();
    assert_eq!(
        tally.first,
        Some((MutationKind::FormValue, "input#c".to_string()))
    );
    assert_eq!(tally.count(MutationKind::FormValue), 2);
    assert_eq!(tally.total(), 2);
    assert!(b.take_script_mutations().is_empty(), "taking resets it");
}

#[test]
fn first_write_names_a_node_without_an_id_by_tag() {
    let (b, _doc) = bound(PAGE);
    b.evaluate("document.getElementById('outside').firstChild.data = 'Bye';")
        .unwrap();
    let tally = b.take_script_mutations();
    // A text node's own write has no element to name.
    assert_eq!(tally.first, Some((MutationKind::Text, String::new())));
    b.evaluate("document.body.innerHTML = '<i>x</i>';").unwrap();
    assert_eq!(
        b.take_script_mutations().first,
        Some((MutationKind::ChildList, "body".to_string()))
    );
}

#[test]
fn a_new_document_drops_the_previous_tally() {
    let (b, _doc) = bound(PAGE);
    b.evaluate("document.getElementById('main').setAttribute('data-x', '1');")
        .unwrap();
    b.set_document(Rc::new(Document::parse_html("<p>x</p>").unwrap()))
        .unwrap();
    assert!(b.take_script_mutations().is_empty());
}

// The page picks its ids: the label the relayout log prints is clipped
// and carries no control characters, so a page cannot flood or forge it.
#[test]
fn a_long_or_multiline_id_is_clipped_in_the_label() {
    let (b, _doc) = bound(PAGE);
    b.evaluate(
        "var m = document.getElementById('main'); \
         m.id = 'x\\nINFO forged ' + 'a'.repeat(100000);",
    )
    .unwrap();
    b.take_script_mutations();
    b.evaluate("m.setAttribute('data-n', '1');").unwrap();
    let (_, label) = b.take_script_mutations().first.expect("a write");
    assert!(!label.chars().any(char::is_control), "{label:?}");
    assert!(label.starts_with("div#x?INFO forged aaa"), "{label:?}");
    assert!(label.ends_with('…'), "{label:?}");
    assert_eq!(label.chars().count(), "div#".len() + 48 + 1);
}

// The incremental-restyle mutation log: one record per dirtying write,
// naming its node, the attribute, and the old class or id.
#[test]
fn mutation_log_records_each_write_per_node() {
    let (b, doc) = bound(&PAGE.replace("<body>", "<body><input id=\"in\" type=\"checkbox\">"));
    let raw = |id: &str| doc.get_element_by_id(id).unwrap().id.raw();
    let (main, outside, input) = (raw("main"), raw("outside"), raw("in"));
    assert!(b.take_mutation_log().is_empty());
    b.evaluate(
        "var m = document.getElementById('main'); \
         m.className = 'box'; \
         m.className = 'box wide'; \
         m.id = 'main2'; \
         m.setAttribute('data-x', '1'); \
         m.style.color = 'red'; \
         var o = document.getElementById('outside'); \
         o.firstChild.data = 'Bye'; \
         m.appendChild(o); \
         m.removeChild(o); \
         m.innerHTML = '<i>x</i>'; \
         var f = document.createDocumentFragment(); \
         f.appendChild(document.createElement('a')); \
         f.appendChild(document.createElement('b')); \
         document.body.appendChild(f); \
         document.getElementById('in').checked = true;",
    )
    .unwrap();
    let log = b.take_mutation_log();
    assert!(!log.full);
    type Row<'a> = (usize, MutationKind, Option<&'a str>, Option<&'a str>, bool);
    let summary: Vec<Row> = log
        .records
        .iter()
        .map(|r| (r.node, r.kind, r.attr.as_deref(), r.old.as_deref(), r.child.is_some()))
        .collect();
    let body = doc.body().unwrap().id.raw();
    let fragment = log.records[9].node;
    assert_ne!(fragment, body);
    let text = doc.get_element_by_id("outside").unwrap().first_child().unwrap().id.raw();
    assert_eq!(
        summary,
        vec![
            // Setting `class` to its value is no write.
            (main, MutationKind::Attribute, Some("class"), Some("box"), false),
            (main, MutationKind::Attribute, Some("id"), Some("main"), false),
            (main, MutationKind::Attribute, Some("data-x"), None, false),
            (main, MutationKind::Style, Some("style"), None, false),
            (text, MutationKind::Text, None, None, false),
            // A move records the parent it left and the one it joined.
            (body, MutationKind::ChildList, None, None, true),
            (main, MutationKind::ChildList, None, None, true),
            (main, MutationKind::ChildList, None, None, true),
            // innerHTML replaces every child.
            (main, MutationKind::ChildList, None, None, false),
            // Filling a detached fragment is recorded too (the engine
            // skips what is not connected); inserting it records its
            // children.
            (fragment, MutationKind::ChildList, None, None, true),
            (fragment, MutationKind::ChildList, None, None, true),
            (body, MutationKind::ChildList, None, None, true),
            (body, MutationKind::ChildList, None, None, true),
            (input, MutationKind::FormValue, Some("checked"), None, false),
        ]
    );
    assert_eq!(log.records[5].child, Some(outside));
    // POSITIONAL-REMOVALS: what leaves a parent records its place; what joins one does not. `outside`
    // was appended after `main`'s own element, which is the one before its gap.
    assert!(log.records[5].gap.is_some(), "the old side of a move");
    assert_eq!(log.records[6].gap, None, "the new side of a move");
    assert!(log.records[7].gap.is_some_and(|g| g.after.is_some()), "a remove");
    assert!(log.records[9..13].iter().all(|r| r.gap.is_none()), "inserts");
    assert!(b.take_mutation_log().is_empty(), "taking resets it");
    assert_eq!(b.take_dirty(), DomDirty::Style, "the bucket is unchanged by the log");
}

#[test]
fn mutation_log_overflows_into_full() {
    let (b, _doc) = bound(PAGE);
    b.evaluate(&format!(
        "var m = document.getElementById('main'); \
         for (var i = 0; i < {}; i++) m.setAttribute('data-n', String(i));",
        crate::MUTATION_LOG_CAP + 1
    ))
    .unwrap();
    let log = b.take_mutation_log();
    assert!(log.full && log.records.is_empty());
    assert!(!log.is_empty());
    assert!(b.take_mutation_log().is_empty());
}

/// #2945: past the cap the frame's view is full and keeps no records, but the writes since the
/// last forced build are kept for its splice, up to the same cap of their own.
#[test]
fn a_full_log_keeps_the_writes_since_the_last_forced_build() {
    let record = |node| crate::MutationRecord { node, kind: crate::MutationKind::Attribute, attr: Some("class".into()), old: None, child: None, gap: None };
    let mut log = crate::MutationLog::default();
    for i in 0..crate::MUTATION_LOG_CAP + 10 {
        log.push(record(i));
    }
    assert!(log.forced_since(false).full, "no forced build yet: the suffix is the whole log");
    log.forced_built();
    log.push(record(1));
    log.push(record(2));
    let suffix = log.forced_since(false);
    assert!(!suffix.full);
    assert_eq!(suffix.records.iter().map(|r| r.node).collect::<Vec<_>>(), vec![1, 2]);
    assert!(log.forced_since(true).full, "an unlogged mark since the forced build");
    for i in 0..crate::MUTATION_LOG_CAP {
        log.push(record(i));
    }
    assert!(log.forced_since(false).full, "the suffix has the same cap");
    let frame = log.take_frame();
    assert!(frame.full && frame.records.is_empty(), "the frame's view stays full");
    assert!(log.take_frame().is_empty(), "taking resets both");
}

/// Exact `LABEL_PART_MAX` (48) keeps the id; one more character adds `…`.
#[test]
fn label_part_boundary_keeps_exactly_forty_eight_chars() {
    let (b, _doc) = bound(PAGE);
    let id48 = "a".repeat(48);
    b.evaluate(&format!(
        "var m = document.getElementById('main'); m.id = '{id48}';"
    ))
    .unwrap();
    b.take_script_mutations();
    b.evaluate("m.setAttribute('data-n', '1');").unwrap();
    let (_, label) = b.take_script_mutations().first.expect("a write");
    assert_eq!(label, format!("div#{id48}"));
    assert!(!label.ends_with('…'), "{label:?}");

    let id49 = "b".repeat(49);
    b.evaluate(&format!("m.id = '{id49}';")).unwrap();
    b.take_script_mutations();
    b.evaluate("m.setAttribute('data-n', '2');").unwrap();
    let (_, label) = b.take_script_mutations().first.expect("a write");
    assert_eq!(label, format!("div#{}…", "b".repeat(48)));
}
