//! DOM-NODE-TABLE: a node removed from the document, that nothing holds, is
//! freed (MEM-SPEEDO, docs/diagnostics/2026-11-30/mem_speedo/).
//!
//! Before this fix the document's node table kept every node the document
//! ever made: 1000 list items added by `innerHTML` and cleared again left
//! 5000 nodes behind, every round. In three Speedometer TodoMVC workloads that
//! was 396k nodes, 138 MB, the largest item of the live heap.
//!
//! The guards are what freeing must not break, each Chrome for Testing
//! 148.0.7778.216's answer (tools/parity_oracle/node_table_release_log.mjs):
//! a removed node script holds stays usable; a listener and an expando on a
//! node of a detached subtree script holds through its root survive a
//! collection and the subtree's reinsertion (jQuery's `detach`); an expando on
//! a connected element survives after script lets go of its wrapper.
//!
//! Runs in `cargo test -p rustkit-bindings --lib` (CI and the batch gate).

use super::*;

/// What a turn's end does (the engine's `sweep_nodes`), then a collection, then the next entry
/// point's release of what the collection freed.
fn turn_end_and_collect(b: &DomBindings) {
    b.sweep_nodes();
    boa_gc::force_collect();
    boa_gc::force_collect();
    b.evaluate("1").unwrap();
}

fn page() -> (DomBindings, Rc<Document>) {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    let doc = Rc::new(Document::parse_html("<html><body><ul id=l></ul></body></html>").unwrap());
    b.set_document(doc.clone()).unwrap();
    (b, doc)
}

fn text(b: &DomBindings, script: &str) -> String {
    match b.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        other => panic!("{other:?}"),
    }
}

const FILL: &str = "var l = document.getElementById('l'), h = '';\
  for (var i = 0; i < 1000; i++) h += '<li><input type=checkbox><label>item ' + i + '</label><button></button></li>';\
  l.innerHTML = h; l.innerHTML = ''; 1";

#[test]
fn nodes_removed_by_inner_html_are_freed() {
    let (b, doc) = page();
    let start = doc.live_node_count();
    let mut counts = Vec::new();
    for _ in 0..5 {
        b.evaluate(FILL).unwrap();
        turn_end_and_collect(&b);
        counts.push(doc.live_node_count());
    }
    // 1000 items of 5 nodes each, five times: 25000 were made. What is left
    // is the page's own nodes and at most one round's slack.
    assert!(
        counts.iter().all(|&n| n <= start + 50),
        "the node table grows with nodes nothing holds: {start} at the start, then {counts:?}"
    );
}

/// A wrapper of a node in the document has no handle of its own (the tree holds the node), so a
/// removed tree is held from its removal until the sweep gives its wrappers a token. Collections
/// between the removal and the sweep (a page's own turn can run many) must not free it. The
/// answer is the held test's own, Chrome for Testing 148.0.7778.216 (`held`).
#[test]
fn a_removed_node_survives_collections_before_the_sweep() {
    let (b, _doc) = page();
    // Made in an earlier turn: the nursery has let go of them.
    b.evaluate("document.getElementById('l').innerHTML = '<li id=a><b>kept</b> text</li><li>other</li>'; 1").unwrap();
    turn_end_and_collect(&b);
    let got = text(&b, "var l = document.getElementById('l'); window.held = l.firstChild; l.innerHTML = ''; 'ok'");
    assert_eq!(got, "ok");
    // No sweep: collections and release points only.
    for _ in 0..3 {
        boa_gc::force_collect();
        b.evaluate("1").unwrap();
    }
    assert_eq!(
        text(&b, "var l = document.getElementById('l'); var t = held.textContent + '|' + held.firstChild.tagName;                  l.appendChild(held); t + '|' + l.children.length + '|' + (document.getElementById('a') === held)"),
        "kept text|B|1|true"
    );
}

/// A turn that only makes nodes (and removes none) still ends with the sweep letting go of the
/// ones nothing took: the nursery holds a made node only until then.
#[test]
fn nodes_made_and_dropped_in_a_turn_that_removes_nothing_are_freed() {
    let (b, doc) = page();
    let mut counts = Vec::new();
    for _ in 0..4 {
        b.evaluate("for (var i = 0; i < 500; i++) document.createElement('div'); 1").unwrap();
        turn_end_and_collect(&b);
        counts.push(doc.live_node_count());
    }
    // The last round's tokens live until the next turn clears the WeakRef keep list (one
    // round's slack, as in `nodes_removed_by_inner_html_are_freed`); the count must not grow.
    assert!(
        counts.iter().all(|&n| n <= counts[0] + 10),
        "made nodes nothing holds are kept: {counts:?}"
    );
}

#[test]
fn a_removed_node_script_holds_stays_usable() {
    let (b, _doc) = page();
    let got = text(
        &b,
        "var l = document.getElementById('l'); l.innerHTML = '<li id=a><b>kept</b> text</li><li>other</li>';\
         window.held = l.firstChild; l.innerHTML = ''; 'ok'",
    );
    assert_eq!(got, "ok");
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "var l = document.getElementById('l'); var t = held.textContent + '|' + held.firstChild.tagName;\
                  l.appendChild(held); t + '|' + l.children.length + '|' + (document.getElementById('a') === held)"),
        "kept text|B|1|true"
    );
}

#[test]
fn a_detached_subtrees_listeners_and_expandos_survive_its_reinsertion() {
    let (b, _doc) = page();
    b.evaluate(
        "var l = document.getElementById('l'); l.innerHTML = '<li><button>go</button></li>';\
         var btn = l.querySelector('button'); window.clicks = 0;\
         btn.addEventListener('click', function () { clicks++; }); btn.mark = 'm';\
         btn = null; window.detached = l; l.remove(); 1",
    )
    .unwrap();
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "document.body.appendChild(detached); var b2 = detached.querySelector('button');\
                  b2.click(); clicks + '|' + b2.mark"),
        "1|m"
    );
}

#[test]
fn a_connected_elements_expando_survives_a_collection() {
    let (b, _doc) = page();
    b.evaluate("document.getElementById('l').note = 'n'; 1").unwrap();
    turn_end_and_collect(&b);
    assert_eq!(text(&b, "String(document.getElementById('l').note)"), "n");
}

/// Talos, #1561 (1): a node something in Rust holds (here a template's content, owned by the
/// template element) keeps its wrapper, so its expandos and listeners survive a collection, as
/// Chrome keeps a wrapper while its node is reachable from anything.
#[test]
fn a_node_rust_holds_keeps_its_wrappers_expandos_and_listeners() {
    let (b, _doc) = page();
    b.evaluate(
        "var l = document.getElementById('l'); l.innerHTML = '<template id=t><p><button>b</button></p></template>';\
         var btn = document.getElementById('t').content.firstChild.firstChild; window.hits = 0;\
         btn.addEventListener('click', function () { hits++; }); btn.note = 'kept'; btn = null; 1",
    )
    .unwrap();
    turn_end_and_collect(&b);
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "var b2 = document.getElementById('t').content.firstChild.firstChild; b2.click(); hits + '|' + b2.note"),
        "1|kept"
    );
}

/// Talos, #1561 (2): a listener whose closure holds its own element, on a removed subtree that
/// nothing else holds, is a cycle wholly in JS: it is collected with the subtree.
#[test]
fn a_removed_subtree_whose_listener_holds_it_is_freed() {
    let (b, doc) = page();
    let start = doc.live_node_count();
    b.evaluate(
        "var l = document.getElementById('l'); l.innerHTML = '<li><button>x</button></li><li>y</li>';\
         var btn = l.querySelector('button'); btn.addEventListener('click', function () { btn.textContent = 'z'; });\
         btn = null; l.innerHTML = ''; 1",
    )
    .unwrap();
    turn_end_and_collect(&b);
    turn_end_and_collect(&b);
    assert!(doc.live_node_count() <= start + 2, "{} nodes left (started with {start})", doc.live_node_count());
}

/// Talos, #1561 (3): a subtree moved from one detached tree into another, and from a detached
/// tree into the document, keeps its listeners and expandos on both sides of a collection.
#[test]
fn subtrees_moved_between_detached_trees_and_into_the_document_keep_their_state() {
    let (b, _doc) = page();
    b.evaluate(
        "window.hits = 0; var a = document.createElement('div'), c = document.createElement('div');\
         a.innerHTML = '<p><i>1</i></p><p><i>2</i></p>';\
         var i1 = a.firstChild.firstChild; i1.mark = 'one'; i1.addEventListener('click', function () { hits++; });\
         var i2 = a.lastChild.firstChild; i2.mark = 'two'; i2.addEventListener('click', function () { hits += 10; });\
         i1 = null; i2 = null; window.keepA = a; window.keepC = c; 1",
    )
    .unwrap();
    turn_end_and_collect(&b);
    // Move the first <p> from a's tree into c's (both detached), and drop the hold on a.
    b.evaluate("keepC.appendChild(keepA.firstChild); window.keepA = null; 1").unwrap();
    turn_end_and_collect(&b);
    turn_end_and_collect(&b);
    // Move c's tree into the document.
    b.evaluate("document.body.appendChild(keepC); window.keepC = null; 1").unwrap();
    turn_end_and_collect(&b);
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "var i = document.body.lastChild.firstChild.firstChild; i.click(); hits + '|' + i.mark"),
        "1|one"
    );
}

/// Atlas, #1561 (1): a freed node's id is never given to another node, so a stale id held
/// anywhere names nothing rather than someone else.
#[test]
fn a_freed_nodes_id_is_never_reused() {
    let (b, doc) = page();
    b.evaluate("var l = document.getElementById('l'); l.innerHTML = '<li>a</li><li>b</li>'; 1").unwrap();
    let before: Vec<usize> = (0..200).filter(|i| doc.get_node(rustkit_dom::NodeId::new(*i)).is_some()).collect();
    let highest = *before.iter().max().unwrap();
    b.evaluate("document.getElementById('l').innerHTML = ''; 1").unwrap();
    turn_end_and_collect(&b);
    b.evaluate("var l = document.getElementById('l'); l.innerHTML = '<li>c</li><li>d</li>'; l.appendChild(document.createElement('b')); 1").unwrap();
    let after: Vec<usize> = (0..400).filter(|i| doc.get_node(rustkit_dom::NodeId::new(*i)).is_some()).collect();
    for id in after.iter().filter(|id| !before.contains(id)) {
        assert!(*id > highest, "id {id} was given out again (the highest before was {highest})");
    }
}

/// A node made and then written (an attribute, its text) in the same turn is in the nursery
/// twice: the `Rc` it was made as and the one the write made. The sweep must let go of the first,
/// which no table names any more, instead of passing it on as another document's root for 64
/// sweeps (in Speedometer, ~47k such nodes held, and 2.6M passes, over one suite run).
#[test]
fn a_node_written_in_the_turn_it_was_made_leaves_nothing_for_later_sweeps() {
    let (b, _doc) = page();
    b.evaluate(
        "var keep = [];\
         for (var i = 0; i < 50; i++) {\
           var e = document.createElement('div'); e.setAttribute('a', 'x' + i); keep.push(e);\
           var t = document.createTextNode('t'); t.data = 'u' + i; keep.push(t);\
         } 1",
    )
    .unwrap();
    turn_end_and_collect(&b);
    assert!(
        !rustkit_dom::detached_pending(),
        "the sweep passed on nodes replaced in their own turn"
    );
    assert_eq!(text(&b, "keep[98].getAttribute('a') + keep[99].data"), "x49u49");
}

/// Pollux, #1561 R1 (1a): a data write (`setAttribute`, `className`, `data`) replaces the node's
/// data, and the new node must keep `wrapped`: a wrapper is made once (a later `wrap` takes the
/// cache), so a connected element wrapped, then written, then removed while script holds it would
/// otherwise have no wrapped id for the sweep, and be freed under script's hand.
#[test]
fn a_removed_node_written_after_it_was_wrapped_stays_usable() {
    let (b, _doc) = page();
    b.evaluate("document.getElementById('l').innerHTML = '<li id=a>x</li>'; window.held = document.getElementById('a'); 1")
        .unwrap();
    turn_end_and_collect(&b);
    b.evaluate("held.setAttribute('data-k', 'v'); held.className = 'completed'; held.mark = 'm'; held.remove(); 1")
        .unwrap();
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "var l = document.getElementById('l'); l.appendChild(held);\
                  held.getAttribute('data-k') + '|' + held.className + '|' + held.mark + '|' + (document.getElementById('a') === held)"),
        "v|completed|m|true"
    );
}

/// Pollux, #1561 R1 (1b): TodoMVC's step (mark an item completed, then remove it) must let the
/// item's wrapper go once nothing holds it: a written node that lost `wrapped` was never put in a
/// token, so its wrapper stayed in the wrapper cache for good (the node itself is freed; the cache
/// entry is what leaks, so the test watches the wrappers through WeakRefs).
#[test]
fn wrappers_of_removed_nodes_written_after_they_were_wrapped_are_freed() {
    let (b, _doc) = page();
    b.evaluate(
        "var l = document.getElementById('l'), h = '';\
         for (var i = 0; i < 50; i++) h += '<li><label>item</label></li>'; l.innerHTML = h;\
         window.refs = []; var items = l.querySelectorAll('li');\
         for (var i = 0; i < items.length; i++) refs.push(new WeakRef(items[i])); items = null; 1",
    )
    .unwrap();
    turn_end_and_collect(&b);
    b.evaluate("var l = document.getElementById('l'); while (l.firstChild) { var li = l.firstChild; li.className = 'completed'; li.remove(); } li = null; 1")
        .unwrap();
    turn_end_and_collect(&b);
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "String(refs.filter(function (w) { return w.deref() !== undefined; }).length)"),
        "0",
        "wrappers of written, removed items nothing holds are kept"
    );
}

/// Pollux, #1561 R1 (1b): the same for nodes made detached and written in a later turn.
#[test]
fn wrappers_of_detached_nodes_written_in_a_later_turn_are_freed() {
    let (b, _doc) = page();
    b.evaluate("window.made = []; window.refs = []; for (var i = 0; i < 50; i++) { var e = document.createElement('div'); made.push(e); refs.push(new WeakRef(e)); } e = null; 1").unwrap();
    turn_end_and_collect(&b);
    b.evaluate("for (var i = 0; i < made.length; i++) made[i].setAttribute('a', 'b'); made = null; 1").unwrap();
    turn_end_and_collect(&b);
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "String(refs.filter(function (w) { return w.deref() !== undefined; }).length)"),
        "0",
        "wrappers of written detached nodes nothing holds are kept"
    );
}

/// Pollux, #1561 R1 (2): a write that detaches children outside the tree-mutation path
/// (`textContent`, `innerHTML`, `innerText`) of a parent already in a detached tree's token must
/// hand the children's wrappers on. Wrapped while connected (a wrapper of a node in the document
/// has no handle of its own), then the tree is removed and swept into one token; a text write then
/// detaches a child script holds, and the sweep must give that child a token of its own, or the
/// child is freed with nothing pinning it.
#[test]
fn a_child_detached_by_a_text_write_on_a_swept_tree_stays_usable() {
    let (b, _doc) = page();
    let cases = [("textContent = 'z'", "Bxm|Iy"), ("innerHTML = ''", "Bxm|Iy"), ("innerText = 'z'", "Bxm|Iy")];
    for (write, want) in cases {
        b.evaluate(
            "var l = document.getElementById('l'); l.innerHTML = '<li id=d><b>x</b><i>y</i></li>';\
             window.d = document.getElementById('d'); window.c = d.firstChild; c.mark = 'm'; window.e = d.lastChild; 1",
        )
        .unwrap();
        turn_end_and_collect(&b);
        b.evaluate("d.remove(); 1").unwrap();
        turn_end_and_collect(&b);
        b.evaluate(&format!("d.{write}; d = null; 1")).unwrap();
        turn_end_and_collect(&b);
        turn_end_and_collect(&b);
        assert_eq!(
            text(&b, "var l = document.getElementById('l'); l.innerHTML = ''; l.appendChild(c); l.appendChild(e);\
                      c.tagName + c.textContent + c.mark + '|' + e.tagName + e.textContent"),
            want,
            "after d.{write}"
        );
    }
}

/// Pollux, #1561 delta R1 (2), and a parity bug of its own: the CharacterData `data` accessors
/// brand-check their receiver (WebIDL: `Illegal invocation`), and `nodeValue` is Node's, not
/// CharacterData's (an element's is null and a write to it does nothing). Before, the `data` setter
/// called on an element reached the native `setText`, replacing its children with no promote.
/// Chrome for Testing 148.0.7778.216 (tools/parity_oracle/node_table_promote_log.mjs, `brand`).
#[test]
fn character_data_accessors_refuse_other_nodes() {
    let (b, _doc) = page();
    assert_eq!(
        text(&b, "var d = document.getElementById('l'); d.innerHTML = '<b>x</b>'; var out = [];\
                  var desc = Object.getOwnPropertyDescriptor(CharacterData.prototype, 'data');\
                  try { desc.set.call(d, 'z'); out.push('set-ok'); } catch (e) { out.push(e.name + ':' + e.message); }\
                  try { desc.get.call(d); out.push('get-ok'); } catch (e) { out.push(e.name + ':' + e.message); }\
                  out.push(String(Object.getOwnPropertyDescriptor(CharacterData.prototype, 'nodeValue')));\
                  d.nodeValue = 'z'; out.push(d.childNodes.length + '/' + d.nodeValue + '/' + d.textContent);\
                  out.join('|')"),
        "TypeError:Illegal invocation|TypeError:Illegal invocation|undefined|1/null/x"
    );
}

/// Pollux, #1561 delta R1 (1): `attachShadow` taking over a declarative shadow root clears the
/// root's children. On a host whose tree left the document and was swept into one token, a child
/// script holds must be swept as a root of its own, not freed with the old token.
/// Chrome for Testing 148.0.7778.216 (tools/parity_oracle/node_table_promote_log.mjs, `dsd`).
#[test]
fn a_child_cleared_from_a_declarative_root_of_a_swept_host_stays_usable() {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(
        Document::parse_html("<html><body><div id=h><template shadowrootmode=open><p id=in>in</p></template></div><ul id=l></ul></body></html>")
            .unwrap(),
    ))
    .unwrap();
    b.evaluate("window.h = document.getElementById('h'); window.p = h.shadowRoot.firstChild; p.mark = 'm'; 1").unwrap();
    turn_end_and_collect(&b);
    b.evaluate("h.remove(); 1").unwrap();
    turn_end_and_collect(&b);
    b.evaluate("var r = h.attachShadow({ mode: 'open' }); window.kids = r.childNodes.length; 1").unwrap();
    turn_end_and_collect(&b);
    turn_end_and_collect(&b);
    assert_eq!(
        text(&b, "document.getElementById('l').appendChild(p); kids + '|' + p.id + p.textContent + p.mark + '|' + p.parentNode.id"),
        "0|ininm|l"
    );
}
