//! What a tree insert costs (DOM-BINDING-CALL, the Census2x elements-script `build` phase: 31.6k
//! `createElement` + `appendChild`). Counted, not timed: a count cannot regress without a failing test.
//! Run by the `rustkit-bindings` unit suite (`cargo test -p rustkit-bindings --lib dom_insert_cost_tests`),
//! which the batch gate's "every crate's suite" stage runs.
use super::*;
use std::cell::Cell;

/// A fragment insert must look at the nodes it inserted, not at everything under the parent they went
/// into: repeated fragment inserts into one big parent were O(parent) each (the frame hook queried the
/// parent's whole subtree for iframes), so O(n^2) over a page's build.
#[test]
fn a_fragment_insert_into_a_big_parent_does_not_walk_the_parent() {
    let bindings = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    // Nested browsing contexts on: the page half of `<iframe>` (web_frames.js) is what hooks tree writes.
    bindings.enable_frames().unwrap();
    bindings
        .set_document(Rc::new(Document::parse_html("<html><body><div id=big></div></body></html>").unwrap()))
        .unwrap();
    let asked = Rc::new(Cell::new(0u64));
    let counter = asked.clone();
    // The stand-in matcher is asked once per node a selector query walks.
    bindings.set_selector_matcher(Rc::new(move |_node, sel, _| {
        if sel == "iframe" {
            counter.set(counter.get() + 1);
        }
        Some(false)
    }));
    bindings
        .evaluate(
            "var big = document.getElementById('big'); \
             for (var i = 0; i < 2000; i++) big.appendChild(document.createElement('span')); 'ok'",
        )
        .unwrap();
    asked.set(0);
    bindings
        .evaluate(
            "for (var j = 0; j < 50; j++) { var f = document.createDocumentFragment(); \
             f.appendChild(document.createElement('p')); big.appendChild(f); } 'ok'",
        )
        .unwrap();
    // Healthy: the 50 inserted <p> (one node each). Failing: 50 x the 2000+ nodes under #big.
    assert!(asked.get() <= 500, "50 one-node fragment inserts into a 2000-child parent walked {} nodes", asked.get());
}

/// What one call costs, counted: bytecode ops, objects the collector allocated, and their bytes, per call,
/// net of the empty loop. The measuring half of `a_tree_build_call_stays_cheap`, run in a child process
/// (the work counters' switch is read once per process).
fn per_call(body: &str, setup: &str) -> (f64, f64, f64) {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    // As the engine builds a page's bindings: nested browsing contexts on, and a selector matcher.
    b.enable_frames().unwrap();
    b.set_selector_matcher(Rc::new(|node, sel, _| Some(node.tag_name() == Some(sel))));
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    b.evaluate(&format!("var f = document.createDocumentFragment(), x = null; {setup}; 'ok'")).unwrap();
    let iters = 2000u64;
    let run = |body: &str| {
        let ops = rustkit_js::bytecode_ops().unwrap();
        let gc = rustkit_js::gc_work().unwrap();
        b.evaluate(&format!("(function(){{ for (var i = 0; i < {iters}; i++) {{ {body} }} return 'ok' }})()")).unwrap();
        let w = rustkit_js::gc_work().unwrap().since(&gc);
        (rustkit_js::bytecode_ops().unwrap() - ops, w.allocations, w.allocated_bytes)
    };
    let empty = run("");
    let cost = run(body);
    let per = |a: u64, e: u64| (a as f64 - e as f64) / iters as f64;
    (per(cost.0, empty.0), per(cost.1, empty.1), per(cost.2, empty.2))
}

/// (name, body, setup, ops budget, collector allocations budget). Budgets are the measured cost with a
/// little room. Before (develop 1910fcb58, frames on as the engine has them): createElement 298 ops and 7
/// allocations, createTextNode 128 and 3, setAttribute 139 and 3, appendChild 712 and 15. The frame hook
/// asked a native query and built a list object for every element it was told of, and every write built a
/// closure. After skipping inactive hooks and proving a bare element holds
/// no frames at insertion, appendChild measures 186 ops and no GC allocations.
const CALLS: &[(&str, &str, &str, f64, f64)] = &[
    ("createElement", "x = document.createElement('div')", "", 185.0, 3.0),
    ("createTextNode", "x = document.createTextNode('t')", "", 145.0, 3.0),
    ("appendChild(el)", "f.appendChild(pool[i])", "var pool = []; for (var k = 0; k < 2000; k++) pool.push(document.createElement('div'))", 210.0, 0.0),
    ("setAttribute", "x.setAttribute('class', 'c')", "x = document.createElement('div')", 155.0, 4.0),
];

#[test]
#[ignore]
fn dom_insert_cost_child() {
    for (name, body, setup, _, _) in CALLS {
        let (ops, allocs, bytes) = per_call(body, setup);
        println!("COST|{name}|{ops:.1}|{allocs:.1}|{bytes:.0}");
    }
}

/// The counting half's reader: each call's cost against its budget. Run by the `rustkit-bindings` unit suite.
#[test]
fn a_tree_build_call_stays_cheap() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "dom_insert_cost_tests::dom_insert_cost_child", "--ignored", "--nocapture", "--test-threads=1"])
        .env("RUSTKIT_WORK_COUNTERS", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let (mut over, mut seen) = (Vec::new(), 0);
    for l in text.lines().filter_map(|l| l.find("COST|").map(|i| &l[i + 5..])) {
        let f: Vec<&str> = l.split('|').collect();
        let (ops, allocs): (f64, f64) = (f[1].parse().unwrap(), f[2].parse().unwrap());
        let (_, _, _, max_ops, max_allocs) = *CALLS.iter().find(|c| c.0 == f[0]).unwrap();
        println!("COST {:<18} {ops:>7.1} ops (budget {max_ops}) {allocs:>5.1} allocations (budget {max_allocs})", f[0]);
        seen += 1;
        if ops > max_ops || allocs > max_allocs {
            over.push(format!("{}: {ops} ops, {allocs} allocations", f[0]));
        }
    }
    assert_eq!(seen, CALLS.len(), "child output: {text}{}", String::from_utf8_lossy(&out.stderr));
    assert!(over.is_empty(), "{over:?}");
}

/// Frame requests (with a URL) a script's inserts ask for, as `markup` is inserted by `put`, with or without
/// the selector matcher the engine always sets (#1647 R1 nits 1 and 2).
fn frames_asked(put: &str, matcher: bool) -> usize {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.enable_frames().unwrap();
    if matcher {
        b.set_selector_matcher(Rc::new(|node, sel, _| Some(node.tag_name() == Some(sel))));
    }
    b.set_document(Rc::new(Document::parse_html("<html><head></head><body></body></html>").unwrap())).unwrap();
    b.scan_frames().unwrap();
    let _ = b.take_frame_requests();
    b.evaluate(put).unwrap();
    b.take_frame_requests().into_iter().filter(|r| r.url.is_some()).count()
}

#[test]
fn a_text_child_followed_by_a_frame_still_needs_the_frame_hook() {
    let put = "var d = document.createElement('div'); \
               d.appendChild(document.createTextNode('before')); \
               d.appendChild(document.createElement('iframe')); \
               document.body.appendChild(d); \
               document.body.appendChild(document.createElement('iframe')); 0";
    assert_eq!(frames_asked(put, true), 2);
}

#[test]
fn a_leaf_cannot_be_inserted_into_itself_or_its_closed_shadow() {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    let errors = b.evaluate(
        "var d = document.createElement('div'), errors = []; \
         try { d.appendChild(d); } catch(e) { errors.push(e.name); } \
         var root = d.attachShadow({mode:'closed'}); \
         try { root.appendChild(d); } catch(e) { errors.push(e.name); } \
         errors.join()",
    ).unwrap();
    assert!(matches!(errors, JsValue::String(s) if s == "HierarchyRequestError,HierarchyRequestError"));
}

/// Iframes at any depth in a fragment, and one iframe holding another as a DOM child, are each asked for once
/// when the fragment goes in (the frames are read before the fragment empties).
#[test]
fn a_fragment_s_nested_and_deep_iframes_are_each_asked_for() {
    let nested = "var f = document.createDocumentFragment(), a = document.createElement('div'), b = document.createElement('p'); \
                  b.appendChild(document.createElement('iframe')); a.appendChild(b); f.appendChild(a); \
                  f.appendChild(document.createElement('iframe')); document.body.appendChild(f); 0";
    assert_eq!(frames_asked(nested, true), 2);
    let in_frame = "var f = document.createDocumentFragment(), o = document.createElement('iframe'); \
                    o.appendChild(document.createElement('iframe')); f.appendChild(o); document.body.appendChild(f); 0";
    assert_eq!(frames_asked(in_frame, true), 2);
}

/// #1647 R1 nit 1 (Atlas: keep develop's behaviour): with no selector matcher a detached fragment cannot be
/// queried, so its frames are found the old way, through the parent after the insert.
#[test]
fn without_a_selector_matcher_a_fragment_s_frames_are_still_found_through_the_parent() {
    let put = "var f = document.createDocumentFragment(); f.appendChild(document.createElement('iframe')); document.body.appendChild(f); 0";
    assert_eq!(frames_asked(put, true), 1);
    assert_eq!(frames_asked(put, false), 1);
}
