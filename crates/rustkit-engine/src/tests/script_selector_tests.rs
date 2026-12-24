use super::*;

fn painted_text(engine: &Engine, view: EngineViewId) -> String {
    let list = engine.views[&view].display_list.as_ref().expect("display list");
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            rustkit_layout::DisplayCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn loaded(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine.load_html(view, html).expect("load");
    (engine, view)
}

/// Evaluate `script` and read its completion value as JS `String()` does
/// (`execute_script` answers with the value's `Debug` form).
fn eval(engine: &mut Engine, view: EngineViewId, script: &str) -> String {
    let out = engine
        .execute_script(view, &format!("String(eval({script:?}))"))
        .unwrap();
    out.strip_prefix("String(\"")
        .and_then(|s| s.strip_suffix("\")"))
        .unwrap_or_else(|| panic!("{script} evaluated to {out}"))
        .to_string()
}

const CARDS: &str = "<html><body>\
    <div class='card featured'><p>a</p><p class='x'>b</p></div>\
    <div class='card'><span><p id='deep'>c</p></span></div>\
    </body></html>";

// querySelector runs the cascade's matcher over the live tree: compound,
// descendant, child, sibling and structural selectors that rustkit-dom's
// one-token matcher answered wrongly (or with nothing).
#[test]
fn query_selector_uses_the_cascade_matcher() {
    let (mut engine, view) = loaded(CARDS);
    let mut js = |s: &str| eval(&mut engine, view, s);
    assert_eq!(js("document.querySelectorAll('.card p').length"), "3");
    assert_eq!(js("document.querySelectorAll('.card > p').length"), "2");
    assert_eq!(js("document.querySelector('div.card.featured p.x').textContent"), "b");
    assert_eq!(js("document.querySelector('p:first-child').textContent"), "a");
    assert_eq!(js("document.querySelector('p:last-child').textContent"), "b");
    assert_eq!(js("document.querySelectorAll('p + p').length"), "1");
    assert_eq!(js("document.querySelector('.featured ~ div').className"), "card");
    // A sibling combinator up the ancestor chain (S7): `~` relates the
    // `div` ancestor to its earlier siblings, read from the DOM, as the
    // cascade does. Chrome finds #deep.
    assert_eq!(js("document.querySelectorAll('.featured ~ div span p').length"), "1");
    assert_eq!(js("document.querySelectorAll('.card, #deep').length"), "3");
    assert_eq!(js("document.querySelectorAll('p:not(.x)').length"), "2");
    // Scoped queries still match against the whole tree: `div p` finds
    // #deep under the second card, whose `div` is the scope itself.
    assert_eq!(js("document.querySelectorAll('.card')[1].querySelectorAll('div p').length"), "1");
    assert_eq!(js("document.querySelectorAll('.card')[1].querySelectorAll('.featured p').length"), "0");
}

// A query visits every node with one selector. A selector that reads
// neither ancestors nor siblings must not pay to build them for each node
// (github's element registry asks `querySelector(tag)` about 400 times,
// 3.3 s of one timer callback).
#[test]
fn context_free_queries_do_not_build_ancestor_and_sibling_context() {
    let mut html = String::from("<html><body>");
    for i in 0..60 {
        html.push_str(&format!("<div class='card c{}' data-n='{}'><p>t</p></div>", i % 3, i));
    }
    html.push_str("<x-thing id='only'></x-thing></body></html>");
    let (mut engine, view) = loaded(&html);
    let mut js = |s: &str| eval(&mut engine, view, s);
    for (selector, want) in [
        ("x-thing", "1"),
        ("#only", "1"),
        (".card", "60"),
        ("div.card.c1", "20"),
        ("[data-n='7']", "1"),
        ("[data-n]", "60"),
        ("x-thing, .c2", "21"),
        ("p:not(.nope)", "60"),
        ("no-such-tag", "0"),
    ] {
        QUERY_CONTEXT_BUILDS.with(|n| n.set(0));
        assert_eq!(js(&format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
        assert_eq!(
            QUERY_CONTEXT_BUILDS.with(|n| n.get()),
            0,
            "{selector} needs no ancestor or sibling context"
        );
    }
    // Selectors that DO read the tree still build it and still answer right.
    for (selector, want) in [
        ("div p", "60"),
        ("p:first-child", "60"),
        (".c0 + .c1", "20"),
        ("body > x-thing", "1"),
    ] {
        QUERY_CONTEXT_BUILDS.with(|n| n.set(0));
        assert_eq!(js(&format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
        assert!(QUERY_CONTEXT_BUILDS.with(|n| n.get()) > 0, "{selector} reads the tree");
    }
}

// MotionMark Suits asks `querySelector('#shape-k path')` for every
// particle it makes, with every particle a sibling under one <svg>. A
// query that placed each candidate among its siblings read all of them
// for each: N^2 per query, 18.7 ms at 400 particles, and the ramp hung.
// A selector that never asks where an element sits among its siblings
// reads none of them. Counts: Chrome for Testing 148.0.7778.216.
#[test]
fn a_query_that_ignores_sibling_position_does_not_read_the_siblings() {
    let mut html = String::from("<html><body><div id='s'>");
    for i in 0..400 {
        html.push_str(if i == 7 { "<p class='k'></p>" } else { "<p></p>" });
    }
    html.push_str("</div></body></html>");
    let (mut engine, view) = loaded(&html);
    let mut js = |s: &str| eval(&mut engine, view, s);
    for (selector, want) in [("#s p", "400"), ("div p", "400"), ("#s > p", "400"), ("#s p[data-x]", "0")] {
        QUERY_SIBLING_VISITS.with(|n| n.set(0));
        assert_eq!(js(&format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
        let visits = QUERY_SIBLING_VISITS.with(|n| n.get());
        assert_eq!(visits, 0, "{selector} read {visits} siblings");
    }
    // Selectors that do read sibling position still answer as Chrome does.
    for (selector, want) in [
        ("#s p:first-child", "1"),
        ("#s p:last-child", "1"),
        ("#s p + p", "399"),
        ("#s .k ~ p", "392"),
        ("#s p:nth-child(2n+1)", "200"),
        ("#s p:nth-of-type(3)", "1"),
        ("#s p:only-child", "0"),
        ("#s p:not(:first-child)", "399"),
        ("#s p:is(:last-child)", "1"),
        ("#s p[data-x='a+b']", "0"),
    ] {
        assert_eq!(js(&format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
    }
}

/// ALLOC-SOURCES: a query visits every element, and copied each one's tag name to lowercase
/// it, though an HTML document's names are lowercase already (the Mac's TodoMVC-jQuery profile:
/// 22 ms of `to_lowercase` under `node_matches`). Over a lowercase document, no copy; the
/// answers are the same.
#[test]
fn a_query_over_lowercase_tags_copies_no_tag_name() {
    let mut html = String::from("<html><body>");
    for i in 0..60 {
        html.push_str(&format!("<div class='card c{}'><p>t</p></div>", i % 3));
    }
    html.push_str("</body></html>");
    let (mut engine, view) = loaded(&html);
    let mut js = |s: &str| eval(&mut engine, view, s);
    for (selector, want) in [("div", "60"), (".card", "60"), ("div p", "60"), ("p:first-child", "60")] {
        QUERY_TAG_COPIES.with(|n| n.set(0));
        assert_eq!(js(&format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
        assert_eq!(QUERY_TAG_COPIES.with(|n| n.get()), 0, "{selector}: no tag name copied");
    }
}

/// NODE-MATCHES-NO-COPY: a query asks about every element with one selector, and each answer
/// that reads the tree built its element's ancestor keys again: every ancestor's tag name,
/// classes and id copied once per descendant (240 copies for `div p` here). Within one query
/// the tree stands still, so each element's key is built once: 122 elements sit above a <p>.
/// Answers: Chrome for Testing 148.0.7778.216.
#[test]
fn a_query_builds_each_ancestor_key_once() {
    let mut html = String::from("<html><body>");
    for i in 0..60 {
        html.push_str(&format!("<div class='card c{}'><section><p>t</p></section></div>", i % 3));
    }
    html.push_str("</body></html>");
    let (mut engine, view) = loaded(&html);
    let mut js = |s: &str| eval(&mut engine, view, s);
    for (selector, want) in [("div p", "60"), ("section p", "60"), (".c1 p", "20"), ("body > div p", "60"), ("div p", "60")] {
        QUERY_KEY_BUILDS.with(|n| n.set(0));
        assert_eq!(js(&format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
        let built = QUERY_KEY_BUILDS.with(|n| n.get());
        assert!(built <= 122, "{selector} built {built} ancestor keys for the 122 elements above a <p>");
    }
}

/// NODE-MATCHES-NO-COPY: a sibling selector placed each of N siblings among the others by
/// building a key for every earlier one: N^2/2 copies of tag names and classes per query
/// (79,800 for 400 siblings). Within one query each sibling's key is built once. Answers:
/// Chrome for Testing 148.0.7778.216.
#[test]
fn a_sibling_query_builds_each_sibling_key_once() {
    let mut html = String::from("<html><body><div id='s'>");
    for i in 0..400 {
        html.push_str(if i == 7 { "<p class='k'></p>" } else { "<p></p>" });
    }
    html.push_str("</div></body></html>");
    let (mut engine, view) = loaded(&html);
    let mut js = |s: &str| eval(&mut engine, view, s);
    // 400 siblings, and #s, body and html above them.
    for (selector, want) in [("#s .k ~ p", "392"), ("#s p + p", "399"), ("#s p:nth-child(2n+1)", "200"), ("#s p:last-child", "1")] {
        QUERY_KEY_BUILDS.with(|n| n.set(0));
        assert_eq!(js(&format!("document.querySelectorAll({selector:?}).length")), want, "{selector}");
        let built = QUERY_KEY_BUILDS.with(|n| n.get());
        assert!(built <= 403, "{selector} built {built} keys for 403 elements");
    }
}

/// NODE-MATCHES-NO-COPY: what one query shares dies with it. Each query reads the tree and
/// the checkedness as they are then: after a class, an attribute, a move, a removal, and the
/// checkedness script sets (which leaves the DOM as it is). Answers: Chrome for Testing
/// 148.0.7778.216.
#[test]
fn each_query_reads_the_dom_and_the_checkedness_as_they_are() {
    let (mut engine, view) = loaded(
        "<html><body><div id='a' class='x'><p id='p1'>1</p></div><div id='b'><p id='p2'>2</p></div>\
         <form><input type='checkbox' id='c'><label id='l'>c</label></form></body></html>",
    );
    let mut js = |s: &str| eval(&mut engine, view, s);
    let count = |js: &mut dyn FnMut(&str) -> String, selector: &str| {
        js(&format!("document.querySelectorAll({selector:?}).length"))
    };
    assert_eq!(count(&mut js, ".x p"), "1");
    assert_eq!(count(&mut js, "[data-on] p"), "0");
    assert_eq!(count(&mut js, "input:checked + label"), "0");
    assert_eq!(count(&mut js, "#b p"), "1");
    // A class: the ancestor's key is the new one.
    js("document.getElementById('b').className = 'x'; 0");
    assert_eq!(count(&mut js, ".x p"), "2");
    // An attribute a carried ancestor holds.
    js("document.getElementById('a').setAttribute('data-on', ''); 0");
    assert_eq!(count(&mut js, "[data-on] p"), "1");
    assert_eq!(js("document.getElementById('p1').matches('[data-on] p')"), "true");
    // A move: p1 now sits under #b.
    js("document.getElementById('b').appendChild(document.getElementById('p1')); 0");
    assert_eq!(count(&mut js, "#b p"), "2");
    assert_eq!(count(&mut js, "#a p"), "0");
    assert_eq!(count(&mut js, "#b p + p"), "1");
    assert_eq!(js("document.getElementById('p1').matches('#b p + p')"), "true");
    // A removal.
    js("document.getElementById('p2').remove(); 0");
    assert_eq!(count(&mut js, "#b p"), "1");
    assert_eq!(count(&mut js, "#b p:first-child"), "1");
    // Checkedness script sets: no attribute changes, the sibling's state does.
    js("document.getElementById('c').checked = true; 0");
    assert_eq!(count(&mut js, "input:checked + label"), "1");
    assert_eq!(js("document.getElementById('l').matches('input:checked + label')"), "true");
    js("document.getElementById('c').checked = false; 0");
    assert_eq!(count(&mut js, "input:checked + label"), "0");
    assert_eq!(js("document.getElementById('l').matches('input:checked + label')"), "false");
}

// Geometry reads answer from the layout the engine just did: the box the
// painter draws is the box script measures.
#[test]
fn script_geometry_reads_come_from_the_layout() {
    let (mut engine, view) = loaded(
        "<html><head><style>body{margin:0} #a{width:120px;height:50px;margin-top:10px;             padding:4px;border:2px solid #000} #wrap{position:relative;margin-left:30px;width:200px}             #in{margin-left:5px;width:50px;height:20px} #off{display:none}</style></head>             <body><div id=a></div><div id=wrap><div id=in></div></div><div id=off></div></body></html>",
    );
    let mut js = |s: &str| eval(&mut engine, view, s);
    // #a: content 120x50 + padding 4 + border 2 each side = 132x62, top margin 10.
    assert_eq!(
        js("var r = document.getElementById('a').getBoundingClientRect(); [r.x, r.y, r.width, r.height].join()"),
        "0,10,132,62"
    );
    assert_eq!(
        js("var a = document.getElementById('a'); [a.offsetWidth, a.offsetHeight, a.clientWidth, a.clientHeight, a.clientLeft, a.clientTop].join()"),
        "132,62,128,58,2,2"
    );
    // #in is inside the positioned #wrap: its offsets are from #wrap's padding edge.
    assert_eq!(
        js("var i = document.getElementById('in'); [i.offsetParent.id, i.offsetLeft, i.offsetTop, i.offsetWidth].join()"),
        "wrap,5,0,50"
    );
    assert_eq!(js("document.getElementById('wrap').getBoundingClientRect().x"), "30");
    // display:none has no box.
    assert_eq!(
        js("var o = document.getElementById('off'); [o.offsetWidth, o.getBoundingClientRect().height, String(o.offsetParent)].join()"),
        "0,0,null"
    );
}

// A shadow root's tree answers the engine's selector matcher, and (until the
// flat tree lands) nothing in it is painted.
#[test]
fn a_shadow_root_answers_queries_and_is_painted() {
    let (mut engine, view) = loaded(
        "<html><head><style>body{margin:0}</style></head><body><div id=h><span slot=x id=a>A</span><b id=gone>B</b></div>\n             <p id=out>outside</p></body></html>",
    );
    assert_eq!(painted_text(&engine, view), "A B outside");
    let mut js = |s: &str| eval(&mut engine, view, s);
    assert_eq!(
        js("var r = document.getElementById('h').attachShadow({ mode: 'open' }); r.innerHTML = '<p class=c id=p>hi</p><slot name=x></slot>'; [r.querySelectorAll('.c').length, r.querySelector('p').id, r.querySelectorAll('p, slot').length, String(document.querySelector('.c')), r.querySelector('slot').assignedElements()[0].id].join()"),
        "1,p,2,null,a"
    );
    // The flat tree: the shadow tree, the span through its slot, and not
    // the <b> no slot takes.
    assert_eq!(painted_text(&engine, view), "hi A outside");
}

// getComputedStyle answers from the cascade the painter used.
#[test]
fn get_computed_style_reads_the_cascade() {
    let (mut engine, view) = loaded(
        "<html><head><style>body{margin:0} .card{color:#336699;font-size:20px;opacity:.5;\n             margin-top:10px;position:relative;visibility:hidden;font-weight:bold;width:100px;height:40px}\n             .gone{display:none} #t{text-transform:uppercase}</style></head>\n             <body><div id=a class=card style='padding-left:6px'>x</div><div id=g class=gone></div>\n             <p id=t>t</p></body></html>",
    );
    let mut js = |s: &str| eval(&mut engine, view, s);
    assert_eq!(
        js("var c = getComputedStyle(document.getElementById('a')); [c.display, c.color, c.fontSize, c.opacity, c.marginTop, c.position, c.visibility, c.fontWeight, c.width, c.height, c.paddingLeft, c.zIndex].join('|')"),
        "block|rgb(51, 102, 153)|20px|0.5|10px|relative|hidden|700|100px|40px|6px|auto"
    );
    assert_eq!(js("getComputedStyle(document.getElementById('g')).display"), "none");
    assert_eq!(js("getComputedStyle(document.getElementById('t')).textTransform"), "uppercase");
    assert_eq!(js("getComputedStyle(document.head).display"), "none");
    // Script writes show through before the next layout.
    assert_eq!(js("var a = document.getElementById('a'); a.style.display = 'inline'; getComputedStyle(a).display"), "inline");
}

#[test]
fn matches_and_closest_use_the_cascade_matcher() {
    let (mut engine, view) = loaded(CARDS);
    let mut js = |s: &str| eval(&mut engine, view, s);
    assert_eq!(js("document.getElementById('deep').matches('.card span > p')"), "true");
    assert_eq!(js("document.getElementById('deep').matches('.featured p')"), "false");
    assert_eq!(
        js("document.getElementById('deep').closest('.card') === document.querySelectorAll('.card')[1]"),
        "true"
    );
    assert_eq!(js("document.getElementById('deep').closest('.featured')"), "null");
    assert_eq!(
        js("try { document.querySelector('p:frobnicate'); 'no throw' } catch (e) { e.name }"),
        "SyntaxError"
    );
    // Nesting past the matcher's cap is invalid like any other list:
    // a SyntaxError from every query entry point. Within it, it matches.
    let nested = |n: usize| format!("{}.card{}", ":is(".repeat(n), ")".repeat(n));
    assert_eq!(js(&format!("document.querySelectorAll('{}').length", nested(10))), "2");
    assert_eq!(js(&format!("document.getElementById('deep').closest('{}').className", nested(10))), "card");
    for call in [
        format!("document.querySelectorAll('{}')", nested(40)),
        format!("document.querySelector('{}')", nested(40)),
        format!("document.getElementById('deep').matches('{}')", nested(40)),
        format!("document.getElementById('deep').closest('{}')", nested(40)),
    ] {
        assert_eq!(js(&format!("try {{ {call}; 'no throw' }} catch (e) {{ e.name }}")), "SyntaxError", "{call}");
    }
}

// The matcher reads the tree as it is now: script moves and class writes
// change what matches, and writes through a query result are painted.
#[test]
fn queries_see_script_writes() {
    let (mut engine, view) = loaded(CARDS);
    let mut js = |s: &str| eval(&mut engine, view, s);
    js("document.querySelector('.card:not(.featured)').classList.add('featured')");
    assert_eq!(js("document.querySelectorAll('.featured p').length"), "3");
    js("document.body.appendChild(document.getElementById('deep'))");
    assert_eq!(js("document.querySelector('body > p').id"), "deep");
    assert_eq!(js("document.querySelectorAll('.card p').length"), "2");
    js("document.querySelector('.card > p.x').textContent = 'B'");
    assert_eq!(painted_text(&engine, view), "a B c");
}
