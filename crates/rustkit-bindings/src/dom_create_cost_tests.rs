//! What a node-creating call costs (DOM-BINDING-CALL, the Census2x elements-script `build` phase:
//! 31.6k `createElement`, about a third of it). Counted, not timed. Run by the `rustkit-bindings` unit
//! suite (`cargo test -p rustkit-bindings --lib dom_create_cost_tests`), the batch gate's every-crate stage.
use super::*;

/// Bytecode ops and collector allocations per call, net of the empty loop (a child process: the work
/// counters' switch is read once per process).
fn per_call(body: &str) -> (f64, f64) {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    // As the engine builds a page's bindings: nested browsing contexts may be on, with the matcher.
    b.set_selector_matcher(Rc::new(|node, sel, _| Some(node.tag_name() == Some(sel))));
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    b.evaluate("var x = null; 'ok'").unwrap();
    let iters = 2000u64;
    let run = |body: &str| {
        let ops = rustkit_js::bytecode_ops().unwrap();
        let gc = rustkit_js::gc_work().unwrap();
        b.evaluate(&format!("(function(){{ for (var i = 0; i < {iters}; i++) {{ {body} }} return 'ok' }})()")).unwrap();
        (rustkit_js::bytecode_ops().unwrap() - ops, rustkit_js::gc_work().unwrap().since(&gc).allocations)
    };
    let (empty, cost) = (run(""), run(body));
    ((cost.0 as f64 - empty.0 as f64) / iters as f64, (cost.1 as f64 - empty.1 as f64) / iters as f64)
}

/// (name, body, ops budget, collector allocations budget). Before (develop f1d0c316): createElement('div') 298
/// ops and 7 allocations, createElement('DIV') (mixed case) the same plus the lowercasing, createTextNode 128 and 3.
const CALLS: &[(&str, &str, f64, f64)] = &[
    ("createElement", "x = document.createElement('div')", 190.0, 6.0),
    ("createTextNode", "x = document.createTextNode('t')", 150.0, 3.0),
];

#[test]
#[ignore]
fn dom_create_cost_child() {
    for (name, body, _, _) in CALLS {
        let (ops, allocs) = per_call(body);
        println!("COST|{name}|{ops:.1}|{allocs:.1}");
    }
}

#[test]
fn a_node_creating_call_stays_cheap() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "dom_create_cost_tests::dom_create_cost_child", "--ignored", "--nocapture", "--test-threads=1"])
        .env("RUSTKIT_WORK_COUNTERS", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let (mut over, mut seen) = (Vec::new(), 0);
    for l in text.lines().filter_map(|l| l.find("COST|").map(|i| &l[i + 5..])) {
        let f: Vec<&str> = l.split('|').collect();
        let (ops, allocs): (f64, f64) = (f[1].parse().unwrap(), f[2].parse().unwrap());
        let (_, _, max_ops, max_allocs) = *CALLS.iter().find(|c| c.0 == f[0]).unwrap();
        println!("COST {:<16} {ops:>7.1} ops (budget {max_ops}) {allocs:>5.1} allocations (budget {max_allocs})", f[0]);
        seen += 1;
        if ops > max_ops || allocs > max_allocs {
            over.push(format!("{}: {ops} ops, {allocs} allocations", f[0]));
        }
    }
    assert_eq!(seen, CALLS.len(), "child output: {text}{}", String::from_utf8_lossy(&out.stderr));
    assert!(over.is_empty(), "{over:?}");
}

/// A tag name is page text: a name `Object.prototype` has (`constructor`, `toString`, `__proto__`) is an
/// unknown element, as in Chrome, not a lookup that answers with an inherited member. Cheap insurance for the
/// interface table the creation path reads (found by the automated security review of this PR; the lookup
/// was the same before it).
#[test]
fn an_object_prototype_name_makes_an_unknown_element() {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_document(Rc::new(Document::parse_html("<html><body></body></html>").unwrap())).unwrap();
    let got = match b
        .evaluate(
            "['constructor', 'toString', '__proto__', 'hasOwnProperty', 'valueOf'].map(function (n) { \
               var el = document.createElement(n); \
               return Object.getPrototypeOf(el) === HTMLElement.prototype && el.localName === n.toLowerCase(); \
             }).join()",
        )
        .unwrap()
    {
        JsValue::String(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(got, "true,true,true,true,true");
}
