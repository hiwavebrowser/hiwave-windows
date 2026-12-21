//! REBUILD-AUDIT-READS (A): `getComputedStyle` laid the page out at the
//! call, before any property was read, and for every property. Chrome brings
//! style up to date when a property is read and lays out only for a
//! layout-dependent property of a rendered box (CSSOM §resolved value:
//! width, height, margins, paddings, insets and the like). On yahoo's
//! offline replay (develop after #1670, 60 s, 2 runs) 42-43 of the 73-78
//! forced `computed_style` layouts read only `display`, `visibility`,
//! `overflow` or `position`: 3.5-3.6 s a run.
//!
//! (B): `innerText` of an element that is not being rendered (no box:
//! `display: none` on itself or an ancestor, or never in the rendered tree)
//! is its `textContent` (HTML §3.2.7). On the same replay 14 of 46 forced
//! `inner_text` layouts were of `<script>` elements.
//!
//! Each `execute_script` is one task; `forced_layouts` counts the forced
//! layouts of all tasks so far (`RelayoutStats`).

#![cfg(all(test, feature = "headless"))]

use super::*;

const PAGE: &str = "<!doctype html><html><head><style>\
    body { margin: 0 }\
    #a { width: 50%; height: 20px; padding: 3px; margin: 4px }\
    .x { display: flex; visibility: hidden; overflow: hidden; position: relative; color: rgb(1, 2, 3) }\
    .y { display: inline-block; visibility: visible; overflow: scroll; position: absolute }\
    #h { display: none }\
    </style></head><body>\
    <div id=a>a<span>s</span></div>\
    <div id=h><span id=inh>i</span><script id=hs>var hidden = 1;</script></div>\
    <p id=p>para <b>bold</b></p>\
    <script id=sc>var t = 1;</script>\
    </body></html>";

fn engine_with(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine.load_html(view, page).expect("load_html");
    (engine, view)
}

fn run(engine: &mut Engine, view: EngineViewId, script: &str) -> String {
    let value = engine.execute_script(view, &format!("String(eval({script:?}))")).unwrap();
    value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or_else(|| panic!("{script} evaluated to {value}"))
        .replace("\\\"", "\"")
}

fn forced(engine: &Engine, view: EngineViewId) -> u64 {
    engine.relayout_stats(view).unwrap().forced_layouts
}

/// The page, with an `<ins>` script put in `<head>` (yahoo's ad-bait shape,
/// #1670) and every element read once, so the reads below start from a
/// published layout with nothing pending.
fn loaded() -> (Engine, EngineViewId) {
    let (mut e, view) = engine_with(PAGE);
    run(
        &mut e,
        view,
        "(() => { const i = document.createElement('ins'); i.id = 'hi'; \
         i.style = 'display:inline-block; position:absolute; visibility:visible'; \
         document.head.appendChild(i); return 1; })()",
    );
    run(&mut e, view, "document.body.offsetHeight");
    (e, view)
}

/// Many properties at once, percentages among them (against the box where a layout
/// resolves them), for the comparison of the style read with the layout read.
const RICH: &str = "font-size: 20px; border: 2px solid red; border-radius: 10%; transform: rotate(10deg) translateX(10%); transform-origin: 10% 20%; box-shadow: 1px 2px 3px red; display: flex; flex: 1 2 30%; gap: 4px; opacity: 0.5; outline: 1px dotted blue; text-decoration: underline; letter-spacing: 2px; line-height: 1.5; min-width: 10%; max-height: 50px; top: 5%; left: 3px; position: relative; inset-inline-end: 2px; transition: color 1s; z-index: 2; cursor: pointer; white-space: pre; --v: 3px; grid-template-columns: 1fr 2fr";

const STYLE_READS: &str = "['a', 'inh', 'hi'].map(function (id) { \
    var s = getComputedStyle(document.getElementById(id)); \
    return id + ':' + [s.display, s.visibility, s.overflow, s.position].join(' '); }).join(', ')";

/// A write, then reads of `display`, `visibility`, `overflow` and `position`
/// in the same task: a visible element, one under `display: none`, one in
/// `<head>`. No forced layout, and the values the write made. Chrome for
/// Testing 148 reads `#inh` (a span under `display: none`) as its own
/// `inline`, and `#hi` (an absolute `inline-block` in `<head>`) as `block`.
#[test]
fn style_reads_after_a_write_force_no_layout() {
    let (mut e, view) = loaded();
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        &format!(
            "document.getElementById('a').className = 'x'; \
             document.getElementById('inh').className = 'y'; \
             document.getElementById('hi').style.visibility = 'hidden'; {STYLE_READS}"
        ),
    );
    assert_eq!(
        got,
        "a:flex hidden hidden relative, inh:block visible scroll absolute, hi:block hidden visible absolute"
    );
    assert_eq!(forced(&e, view) - before, 0, "style reads lay nothing out");
    // They were brought up to date by style-only builds, which are counted on their own.
    assert!(e.relayout_stats(view).unwrap().forced_styles >= 1);
}

/// The same task, then `width` and `height` of the rendered box: exactly one
/// forced layout, and the used values (`50%` of 400px is 200px).
#[test]
fn a_layout_read_after_the_style_reads_forces_exactly_one_layout() {
    let (mut e, view) = loaded();
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        &format!(
            "var a = document.getElementById('a'); a.className = 'x'; \
             document.getElementById('inh').className = 'y'; var st = {STYLE_READS}; \
             a.style.height = '30px'; \
             var s = getComputedStyle(a); \
             st + ' | ' + [s.width, s.height, s.paddingLeft, s.marginTop, s.display].join(' ')"
        ),
    );
    assert_eq!(
        got,
        "a:flex hidden hidden relative, inh:block visible scroll absolute, hi:block visible visible absolute \
         | 200px 30px 3px 4px flex"
    );
    assert_eq!(forced(&e, view) - before, 1, "one layout, for the layout-dependent reads");
}

/// A property read with no write before it, on a published layout, still
/// lays nothing out (LAT7), and the layout-dependent ones answer as before.
#[test]
fn reads_on_a_clean_tree_force_nothing() {
    let (mut e, view) = loaded();
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "var s = getComputedStyle(document.getElementById('a')); [s.display, s.width, s.height, s.top].join(' ')",
    );
    assert_eq!(got, "block 200px 20px auto");
    assert_eq!(forced(&e, view) - before, 0);
}

/// What the style-only reads give is what a layout gives, property by
/// property: every name the computed declaration lists, read after a write
/// from the style path, then again after a layout read in the same task.
#[test]
fn every_property_reads_the_same_before_and_after_the_layout() {
    let (mut e, view) = loaded();
    let names = run(
        &mut e,
        view,
        &format!(
            "var n = {{}}, r = document.createElement('div'); r.style.cssText = '{RICH}'; \
             document.body.appendChild(r); \
             [document.getElementById('a'), r].forEach(function (el) {{ var s = getComputedStyle(el); \
               for (var i = 0; i < s.length; i++) n[s.item(i)] = 1; }}); \
             r.remove(); Object.keys(n).concat(['--v', 'border-radius', 'inset', 'margin', 'padding', 'float']).join(',')"
        ),
    );
    assert!(names.split(',').count() > 100, "the declaration lists its longhands: {names}");
    let names: Vec<&str> = names.split(',').collect();
    let list = names.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(",");
    let rich = format!("el.style.cssText = '{RICH}'");
    for (id, write) in [
        ("a", "el.className = 'x'"),
        ("inh", "el.className = 'y'"),
        ("hi", "el.style.color = 'rgb(9, 8, 7)'"),
        ("p", "el.style.cssText = 'font-size: 20px; border: 2px solid red; transform: rotate(10deg)'"),
        ("p", rich.as_str()),
        ("p", "el.style.cssText = 'display: inline; border-radius: 3px 50%; padding: 1em'"),
    ] {
        let got = run(
            &mut e,
            view,
            &format!(
                "var el = document.getElementById('{id}'); {write}; var names = [{list}]; \
                 var s1 = getComputedStyle(el), before = names.map(function (n) {{ return s1.getPropertyValue(n); }}); \
                 document.body.offsetHeight; \
                 var s2 = getComputedStyle(el), after = names.map(function (n) {{ return s2.getPropertyValue(n); }}); \
                 names.filter(function (n, i) {{ return before[i] !== after[i]; }}) \
                     .map(function (n) {{ return n + ' ' + s1.getPropertyValue(n) + ' -> ' + s2.getPropertyValue(n); }}).join('; ')"
            ),
        );
        assert_eq!(got, "", "#{id}: values differ between the style read and the layout read");
    }
}

/// A computed declaration held across tasks. Pinned as it was before the
/// reads went lazy (#1670's develop): a value already read stays what it
/// read; a later `getComputedStyle` reads the write.
#[test]
fn a_held_declaration_keeps_what_it_read() {
    let (mut e, view) = loaded();
    run(&mut e, view, "window.cs = getComputedStyle(document.getElementById('a')); cs.display + cs.width");
    run(&mut e, view, "document.getElementById('a').className = 'x'; 0");
    let got = run(
        &mut e,
        view,
        "[cs.display, cs.width, getComputedStyle(document.getElementById('a')).display].join(' ')",
    );
    assert_eq!(got, "block 200px flex");
}

/// (B) A write, then `innerText` of elements that are not being rendered: a
/// `<script>` in `<body>`, one under `display: none`, the hidden `<div>`
/// itself. Each is its `textContent`, and nothing is laid out. Chrome for
/// Testing 148: the script text as written.
#[test]
fn inner_text_of_an_element_not_rendered_is_its_text_content_with_no_layout() {
    let (mut e, view) = loaded();
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "document.getElementById('a').className = 'x'; \
         ['sc', 'hs', 'h'].map(function (id) { var el = document.getElementById(id); \
           return el.innerText === el.textContent ? el.innerText : 'differs: ' + el.innerText; }).join('|')",
    );
    assert_eq!(got, "var t = 1;|var hidden = 1;|ivar hidden = 1;");
    assert_eq!(forced(&e, view) - before, 0, "an element with no box needs no layout");
}

/// (B) A rendered element's `innerText` after a write still follows the
/// write's styles (CH2.E13): `#a` set to `display: none` reads its text
/// content; `#p` reads its rendered text. A guard, green on develop.
#[test]
fn inner_text_after_a_write_reads_the_new_styles() {
    let (mut e, view) = loaded();
    let got = run(
        &mut e,
        view,
        "var p = document.getElementById('p'); p.lastChild.style.display = 'none'; \
         var a = document.getElementById('a'); a.style.display = 'none'; \
         JSON.stringify([p.innerText, a.innerText])",
    );
    assert_eq!(got, r#"["para","as"]"#, "as develop reads them");
}

/// A style read on a page with an `@container` rule takes the forced layout, as on develop: a
/// style-only build answers the queries with the last layout's container sizes, so a write that
/// resizes a container would read the old answer. Here the container grows from 200px to 400px
/// and the child's `@container (min-width: 300px)` rule hides it: the same task reads `none`,
/// the value after a layout (Chrome reads it after its layout too).
#[test]
fn a_style_read_under_a_container_query_reads_the_value_after_layout() {
    let (mut e, view) = engine_with(
        "<!doctype html><html><head><style>body { margin: 0 }\
         #box { container-type: inline-size; width: 200px }\
         @container (min-width: 300px) { #kid { display: none } }\
         </style></head><body><div id=box><span id=kid>k</span></div></body></html>",
    );
    assert_eq!(run(&mut e, view, "getComputedStyle(document.getElementById('kid')).display"), "inline");
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "document.getElementById('box').style.width = '400px'; \
         getComputedStyle(document.getElementById('kid')).display",
    );
    assert_eq!(got, "none", "the query answered with the container's new width");
    assert_eq!(forced(&e, view) - before, 1, "a page with container rules lays out, as on develop");
}

/// A page with `@container` rules, a query container `#box` holding `#kid`, a block `#wrap`
/// (400px, not a container) holding `#k2`, and `#free` outside both.
const CONTAINER_PAGE: &str = "<!doctype html><html><head><style>body { margin: 0 }\
    #box { container-type: inline-size; width: 200px }\
    #wrap { width: 400px } #wrap.ct { container-type: inline-size }\
    @container (min-width: 300px) { #kid, #k2 { display: none } }\
    .x { display: flex; visibility: hidden }\
    </style></head><body><div id=box><span id=kid>k</span></div>\
    <div id=wrap><span id=k2>k2</span></div><p id=free>f <span id=fs>s</span></p></body></html>";

/// (1) The `@container` guard is per element: on a page with container rules, an element no
/// query container is above reads style after a write with no layout, and right.
#[test]
fn a_style_read_outside_every_query_container_forces_no_layout() {
    let (mut e, view) = engine_with(CONTAINER_PAGE);
    run(&mut e, view, "document.body.offsetHeight");
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "document.getElementById('box').style.width = '400px'; \
         var f = document.getElementById('fs'); f.className = 'x'; \
         var s = getComputedStyle(f); [s.display, s.visibility, document.getElementById('free').innerText].join(' ')",
    );
    assert_eq!(got, "flex hidden f");
    assert_eq!(forced(&e, view) - before, 0, "no query container above #fs or in #free");
    assert!(e.relayout_stats(view).unwrap().forced_styles >= 1);
    // The same task, then the element under the resized container: a layout, and its answer.
    let got = run(
        &mut e,
        view,
        "document.getElementById('box').style.width = '200px'; getComputedStyle(document.getElementById('fs')).display + ' ' + \
         (document.getElementById('box').style.width = '400px', getComputedStyle(document.getElementById('kid')).display)",
    );
    assert_eq!(got, "flex none");
}

/// (2) A write in the task makes an ancestor a query container: the style-only build shows it,
/// is set aside, and the read lays out. `#wrap` is 400px, so `#k2` under it matches
/// `@container (min-width: 300px)` once `#wrap` is a container (Chrome: `none`).
#[test]
fn a_write_that_makes_an_ancestor_a_container_reads_the_value_after_layout() {
    let (mut e, view) = engine_with(CONTAINER_PAGE);
    assert_eq!(run(&mut e, view, "getComputedStyle(document.getElementById('k2')).display"), "inline");
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "document.getElementById('wrap').className = 'ct'; getComputedStyle(document.getElementById('k2')).display",
    );
    assert_eq!(got, "none");
    assert_eq!(forced(&e, view) - before, 1, "the read under the new container lays out");
}

/// #1699 R1 nit (b): a held declaration whose two maps are taken at two moments. `display`
/// (style map) is read before a write, `width` (layout map) first after it: each map is the
/// DOM as it was at its first read, so the object answers `block` (before the write) beside
/// `100px` (after it). Pinned as it is. Chrome's object is fully live: it reads `flex 100px`
/// (both after the write).
#[test]
fn a_held_declaration_takes_each_map_at_its_first_read() {
    let (mut e, view) = loaded();
    run(&mut e, view, "window.cs = getComputedStyle(document.getElementById('a')); cs.display");
    let got = run(
        &mut e,
        view,
        "var a = document.getElementById('a'); a.className = 'x'; a.style.width = '100px'; \
         [cs.display, cs.width].join(' ')",
    );
    assert_eq!(got, "block 100px");
}

/// #1699 delta R1 (1): `innerText` reads its descendants' styles, so a query container in its
/// subtree sends it to the layout. `#ct` (a container inside `#outer`, which is none) grows
/// from 200px to 400px, and `@container (min-width: 300px)` hides `#gone`: the same task
/// reads the text after the layout, without it.
#[test]
fn inner_text_with_a_query_container_below_reads_the_text_after_layout() {
    let (mut e, view) = engine_with(
        "<!doctype html><html><head><style>body { margin: 0 }\
         #ct { container-type: inline-size; width: 200px }\
         @container (min-width: 300px) { #gone { display: none } }\
         </style></head><body><div id=outer><div id=ct>kept <span id=gone>gone</span></div></div></body></html>",
    );
    assert_eq!(run(&mut e, view, "document.getElementById('outer').innerText"), "kept gone");
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "document.getElementById('ct').style.width = '400px'; document.getElementById('outer').innerText",
    );
    assert_eq!(got, "kept");
    assert_eq!(forced(&e, view) - before, 1, "a container in the subtree: the layout path");
}

/// #1699 delta R1 (2): a shadow host's child that no slot takes has no flat-tree parent to
/// follow up to a container, so on a page with `@container` rules its style read takes the
/// layout, and reads what a layout read gives.
#[test]
fn a_host_child_with_no_assigned_slot_takes_the_layout_path() {
    let (mut e, view) = engine_with(CONTAINER_PAGE);
    run(
        &mut e,
        view,
        "var h = document.getElementById('free'); var u = document.createElement('span'); u.id = 'u'; \
         h.appendChild(u); h.attachShadow({mode: 'open'}).innerHTML = '<b>no slot</b>'; \
         document.body.offsetHeight",
    );
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "var u = document.getElementById('u'); u.className = 'x'; getComputedStyle(u).visibility",
    );
    assert_eq!(forced(&e, view) - before, 1, "unknown flat-tree parent: the layout path");
    let after = run(&mut e, view, "getComputedStyle(document.getElementById('u')).visibility");
    assert_eq!(got, after, "the read gave what a layout gives");
}

/// #1699 HOLD (review 6207232352): `innerText`'s subtree check must see a query container in
/// a descendant host's shadow tree, above a slotted light child. `#sc` in `#host`'s shadow tree
/// grows from 200px to 400px; `@container (min-width: 300px)` hides the slotted `.q`. The same
/// task reads `kept`, as the layout path (and develop) does.
#[test]
fn inner_text_sees_a_query_container_in_a_descendant_shadow_tree() {
    let (mut e, view) = engine_with(
        "<!doctype html><html><head><style>body { margin: 0 }\
         @container (min-width: 300px) { .q { display: none } }\
         </style></head><body><div id=outer><div id=host><span class=q>gone</span><span>kept</span></div></div></body></html>",
    );
    run(
        &mut e,
        view,
        "document.getElementById('host').attachShadow({mode: 'open'}).innerHTML = \
         '<div id=sc style=\"container-type:inline-size;width:200px\"><slot></slot></div>'; \
         document.body.offsetHeight",
    );
    let before = forced(&e, view);
    let got = run(
        &mut e,
        view,
        "document.getElementById('host').shadowRoot.getElementById('sc').style.width = '400px'; \
         document.getElementById('outer').innerText",
    );
    assert_eq!(got, "kept");
    assert_eq!(forced(&e, view) - before, 1, "a container in a shadow tree below: the layout path");
}
