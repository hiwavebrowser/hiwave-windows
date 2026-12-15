//! The event path through a closed shadow root (CLOSED-ROOT-COMPOSEDPATH): what `composedPath()`, `target`
//! and `relatedTarget` show each listener, and which listeners hear the event at all, when the path
//! crosses an open root, a closed root and a slot. Every expected string is what pinned Chrome
//! 148.0.7778.216 logged for the same script on a file page (headless, `--dump-dom`): one line per
//! listener, `label:t=<target>:rt=<relatedTarget>:p=<composedPath>`, then the event's target and
//! relatedTarget after the dispatch. `undef` is `relatedTarget` of a plain Event.
//!
//! Runs in: `cargo test -p rustkit-bindings --lib closed_root_event_path_tests` (every crate's suite,
//! batch gate stage 1).

use super::*;

const PAGE: &str = "<html><body><div id=top><div id=h1><i id=lit slot=s></i></div></div></body></html>";

/// document > #top > #h1 (open root r1: #m > [#h2 (closed root r2: #in > #b), slot#sl]); `lit` is
/// slotted into `sl`. `run(make, from, extra)` listens for `x` at twelve nodes, dispatches `make()`
/// at `from`, and answers each listener's view, then the event's target and relatedTarget.
const SETUP_JS: &str = r#"
    function nm(n) { return n === null ? 'null' : n === undefined ? 'undef' : n === window ? 'window' : n === document ? 'document' : n.nodeType === 11 ? '#' + (n.host ? n.host.id : '?') : (n.id || n.nodeName); }
    function path(e) { return e.composedPath().map(nm).join('>'); }
    var h1 = document.getElementById('h1');
    var r1 = h1.attachShadow({ mode: 'open' });
    r1.innerHTML = '<div id=m><div id=h2></div><slot name=s id=sl></slot></div>';
    var h2 = r1.getElementById('h2');
    var r2 = h2.attachShadow({ mode: 'closed' });
    r2.innerHTML = '<p id=in><button id=b></button></p>';
    var b = r2.getElementById('b'), inn = r2.getElementById('in'), lit = document.getElementById('lit'), sl = r1.getElementById('sl'), m = r1.getElementById('m'), top_ = document.getElementById('top');
    var ALL = [['win', window], ['doc', document], ['top', top_], ['h1', h1], ['r1', r1], ['m', m], ['sl', sl], ['h2', h2], ['r2', r2], ['in', inn], ['b', b], ['lit', lit]];
    function run(mk, from, extra) {
        var log = [];
        var fns = ALL.map(function (p) { var f = function (e) { log.push(p[0] + ':t=' + nm(e.target) + ':rt=' + nm(e.relatedTarget) + ':p=' + path(e)); if (extra) extra(p[0], e); }; p[1].addEventListener('x', f); return [p[1], f]; });
        var ev = mk();
        from.dispatchEvent(ev);
        fns.forEach(function (q) { q[0].removeEventListener('x', q[1]); });
        return (log.join(' | ') || '(none)') + ' || after t=' + nm(ev.target) + ' rt=' + nm(ev.relatedTarget);
    }
    function plain(composed) { return function () { return new Event('x', { bubbles: true, composed: composed }); }; }
    function mouse(rt) { return function () { return new MouseEvent('x', { bubbles: true, composed: true, relatedTarget: rt }); }; }
"#;

fn bound_with_setup() -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html(PAGE).unwrap())).unwrap();
    b.evaluate(SETUP_JS).unwrap();
    b
}

fn ev(b: &DomBindings, script: &str) -> String {
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        other => format!("{other:?}"),
    }
}

#[test]
fn a_composed_event_from_a_closed_tree_shows_outside_listeners_a_path_that_starts_at_the_host() {
    let b = bound_with_setup();
    assert_eq!(
        ev(&b, "run(plain(true), b)"),
        "b:t=b:rt=undef:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | in:t=b:rt=undef:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | r2:t=b:rt=undef:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | h2:t=h2:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | m:t=h2:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | r1:t=h2:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | h1:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | top:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | doc:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | win:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window || after t=h1 rt=undef"
    );
}

#[test]
fn a_non_composed_event_from_inside_a_closed_tree_has_no_target_after_dispatch() {
    let b = bound_with_setup();
    assert_eq!(
        ev(&b, "run(plain(false), inn)"),
        "in:t=in:rt=undef:p=in>#h2 | r2:t=in:rt=undef:p=in>#h2 || after t=null rt=undef"
    );
}

#[test]
fn a_slotted_nodes_path_runs_through_its_slot() {
    let b = bound_with_setup();
    assert_eq!(
        ev(&b, "run(plain(true), lit)"),
        "lit:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window | sl:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window | m:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window | r1:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window | h1:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window | top:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window | doc:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window | win:t=lit:rt=undef:p=lit>sl>m>#h1>h1>top>BODY>HTML>document>window || after t=lit rt=undef"
    );
}

#[test]
fn a_related_target_in_a_closed_tree_is_retargeted_for_outside_listeners() {
    let b = bound_with_setup();
    assert_eq!(
        ev(&b, "run(mouse(b), top_)"),
        "top:t=top:rt=h1:p=top>BODY>HTML>document>window | doc:t=top:rt=h1:p=top>BODY>HTML>document>window | win:t=top:rt=h1:p=top>BODY>HTML>document>window || after t=top rt=h1"
    );
}

#[test]
fn listeners_outside_a_closed_tree_do_not_hear_an_event_between_two_nodes_of_it() {
    let b = bound_with_setup();
    assert_eq!(
        ev(&b, "run(mouse(b), inn)"),
        "in:t=in:rt=b:p=in>#h2 | r2:t=in:rt=b:p=in>#h2 || after t=null rt=null"
    );
}

#[test]
fn an_event_at_a_host_whose_related_target_is_inside_it_reaches_no_listener() {
    let b = bound_with_setup();
    assert_eq!(
        ev(&b, "run(mouse(b), h1)"),
        "(none) || after t=null rt=b"
    );
}

#[test]
fn moving_the_host_mid_dispatch_does_not_change_what_later_listeners_see() {
    let b = bound_with_setup();
    assert_eq!(
        ev(&b, "run(plain(true), b, function (label) { if (label === 'b') document.body.appendChild(h1); })"),
        "b:t=b:rt=undef:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | in:t=b:rt=undef:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | r2:t=b:rt=undef:p=b>in>#h2>h2>m>#h1>h1>top>BODY>HTML>document>window | h2:t=h2:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | m:t=h2:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | r1:t=h2:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | h1:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | top:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | doc:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window | win:t=h1:rt=undef:p=h2>m>#h1>h1>top>BODY>HTML>document>window || after t=h1 rt=undef"
    );
}
