//! QUERY-SCOPE: what a script query visits. A query ran the full selector
//! matcher on every element under its scope, building each one's ancestor
//! chain, so its cost grew with the whole document: MotionMark Suits'
//! `querySelector('#shape-k path')` was a few ms at 3,200 particles, and
//! jQuery and frameworks query constantly. Chrome stops `querySelector` at
//! the first match, looks for `#id x` only under the element(s) with that
//! id, and rejects an element on its own compound before walking up.
//!
//! Every count and first match below is Chrome for Testing 148.0.7778.216's
//! for the same page.

use super::*;

const PAGE: &str = r#"<!doctype html><html><body>
<div id="pre"></div>
<div id="s" class="c"><p class="a"></p><div id="inner"><p></p><span></span></div><p></p></div>
<p class="after"></p><p class="after"></p>
<div id="d"><p></p><p></p></div><div id="d"><p></p><p></p></div>
<div id="t"><p></p></div>
<script>
var pre = document.getElementById("pre");
for (var i = 0; i < 400; i++) { pre.appendChild(document.createElement("p")); pre.appendChild(document.createElement("span")); }
</script></body></html>"#;

fn loaded() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine.load_html(view, PAGE).expect("load");
    (engine, view)
}

/// `script`'s completion value as JS `String()` reads it.
fn js(engine: &mut Engine, view: EngineViewId, script: &str) -> String {
    let out = engine.execute_script(view, &format!("String({script})")).unwrap();
    out.strip_prefix("String(\"")
        .and_then(|s| s.strip_suffix("\")"))
        .unwrap_or_else(|| panic!("{script} evaluated to {out}"))
        .to_string()
}

/// `script`'s value, with how many elements the matcher was asked about
/// and how many ancestor chains it built for them.
fn counted(engine: &mut Engine, view: EngineViewId, script: &str) -> (String, u64, u64) {
    QUERY_NODE_VISITS.with(|n| n.set(0));
    QUERY_CONTEXT_BUILDS.with(|n| n.set(0));
    let out = js(engine, view, script);
    (out, QUERY_NODE_VISITS.with(|n| n.get()), QUERY_CONTEXT_BUILDS.with(|n| n.get()))
}

#[test]
fn query_selector_stops_at_the_first_match() {
    let (mut engine, view) = loaded();
    // 800 elements under #pre come first; the first <p> is its first child,
    // after the validity check and html, head, body and #pre in tree order.
    let (out, visits, _) = counted(&mut engine, view, "document.querySelector('p').parentNode.id");
    assert_eq!(out, "pre");
    assert!(visits <= 8, "querySelector('p') asked about {visits} elements");
    let (out, visits, _) = counted(&mut engine, view, "document.querySelector('div p').parentNode.id");
    assert_eq!(out, "pre");
    assert!(visits <= 8, "querySelector('div p') asked about {visits} elements");
}

#[test]
fn an_id_led_query_looks_only_under_that_id() {
    let (mut engine, view) = loaded();
    for (selector, want) in [("#s p", "3"), ("#s > p", "2"), ("#inner p", "1"), ("#s #inner p", "1"), ("#nope p", "0")] {
        let (out, visits, _) = counted(&mut engine, view, &format!("document.querySelectorAll({selector:?}).length"));
        assert_eq!(out, want, "{selector}");
        // #s holds 5 elements; the 800 under #pre are never asked about.
        assert!(visits <= 8, "{selector} asked about {visits} elements");
    }
    let (out, visits, _) = counted(&mut engine, view, "document.querySelector('#s p').className");
    assert_eq!(out, "a");
    assert!(visits <= 4, "querySelector('#s p') asked about {visits} elements");
}

#[test]
fn an_element_whose_own_compound_fails_builds_no_ancestor_chain() {
    let (mut engine, view) = loaded();
    let (out, _, builds) = counted(&mut engine, view, "document.querySelectorAll('div q').length");
    assert_eq!(out, "0");
    assert_eq!(builds, 0, "'div q' built {builds} ancestor chains with no <q> in the page");
    // 408 <p>s match; the 400 <span>s and the divs are turned away on their tag.
    let (out, _, builds) = counted(&mut engine, view, "document.querySelectorAll('div p').length");
    assert_eq!(out, "408");
    assert!(builds <= 420, "'div p' built {builds} ancestor chains for 408 candidates");
}

/// What the cuts must not change: Chrome's answers, with duplicate ids, a
/// sibling combinator after the id, lists, compounds and scoped queries.
#[test]
fn scoped_and_id_led_queries_still_answer_as_chrome_does() {
    let (mut engine, view) = loaded();
    for (selector, want) in [
        ("#s p", "3"),
        ("#s > p", "2"),
        ("#s p + p", "0"),
        ("#s ~ p", "2"),
        ("#s p, #t p", "4"),
        ("#s.c p", "3"),
        ("#s:not(.x) p", "3"),
        ("#d p", "4"),
        ("#d > p", "4"),
        ("#S p", "0"),
        ("#s span", "1"),
        ("#s *", "5"),
        ("div p", "408"),
        ("body > div > p", "407"),
        ("#nope p", "0"),
        ("#inner p", "1"),
        ("#s #inner p", "1"),
        ("#s div p", "1"),
    ] {
        assert_eq!(js(&mut engine, view, &format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
    }
    for (script, want) in [
        ("document.getElementById('inner').querySelectorAll('#s p').length", "1"),
        ("document.getElementById('inner').querySelectorAll('#inner p').length", "1"),
        ("document.getElementById('inner').querySelectorAll('#t p').length", "0"),
        ("document.getElementById('s').querySelectorAll('#inner p').length", "1"),
        ("document.querySelector('#s p').className", "a"),
        ("document.querySelector('#s ~ p').className", "after"),
        ("document.querySelector('p').parentNode.id", "pre"),
        ("document.querySelector('div p').parentNode.id", "pre"),
    ] {
        assert_eq!(js(&mut engine, view, script), want, "{script}");
    }
}
