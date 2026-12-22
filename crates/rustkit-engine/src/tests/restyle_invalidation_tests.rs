//! Incremental restyle PR 1: the invalidation index's classification, and
//! the dirty-set superset test (the design note's §4 Test 1, invariant I2):
//! for each fixture page and mutation, build in full, apply the mutation
//! through the bindings, build in full again, and check that every element
//! whose computed style changed is covered by the predicted `DirtySet`.

use super::*;
use crate::restyle_invalidation::{
    DirtySet, HasSubject, InvalidationIndex, ANCESTOR, ANYWHERE, BOX, IN_HAS, LAYOUT, PAINT, PAINT_DECLARED, POSITIONAL, SIBLING, STYLE,
    SUBJECT, SUBTREE_STYLE,
};

fn index(selectors: &[&str]) -> InvalidationIndex {
    let mut ix = InvalidationIndex::default();
    for s in selectors {
        // As the sheet parser hands selectors over: escapes resolved.
        ix.note_selector(&rustkit_css::encode_selector_escapes(s));
    }
    ix
}

fn flags(map: &HashMap<String, u8>, key: &str) -> u8 {
    map.get(key).copied().unwrap_or(0)
}

#[test]
fn index_places_tokens_by_combinator() {
    let ix = index(&[".a .b > .c", "#top + .d ~ .e", "[data-open] .x[data-k=v]", ".subj"]);
    assert_eq!(flags(&ix.classes, "a"), ANCESTOR);
    assert_eq!(flags(&ix.classes, "b"), ANCESTOR);
    assert_eq!(flags(&ix.classes, "c"), SUBJECT);
    assert_eq!(flags(&ix.ids, "top"), SIBLING | POSITIONAL);
    assert_eq!(flags(&ix.classes, "d"), SIBLING | POSITIONAL);
    assert_eq!(flags(&ix.classes, "e"), SUBJECT | POSITIONAL);
    assert_eq!(flags(&ix.attributes, "data-open"), ANCESTOR);
    assert_eq!(flags(&ix.attributes, "data-k"), SUBJECT);
    assert_eq!(flags(&ix.classes, "subj"), SUBJECT);
    assert!(ix.positional, "a sibling combinator reads position");
    assert!(!ix.has);
    assert_eq!(flags(&ix.classes, "absent"), 0);
}

#[test]
fn index_marks_structural_rules_positional() {
    let ix = index(&["li.row:nth-child(odd)", ".p:empty", ".q"]);
    assert_eq!(flags(&ix.classes, "row"), SUBJECT | POSITIONAL);
    assert_eq!(flags(&ix.pseudos, "nth-child"), SUBJECT | POSITIONAL);
    assert_eq!(flags(&ix.pseudos, "empty"), SUBJECT | POSITIONAL);
    assert_eq!(flags(&ix.classes, "q"), SUBJECT);
    assert!(ix.positional);
    assert!(!index(&[".q", "#r .s"]).positional);
}

#[test]
fn index_reads_into_functional_pseudo_classes() {
    let ix = index(&[
        ".a:not(.b)",
        ":is(.c, .d) .e",
        ".f:not(.g .h)",
        ".i:has(> .j)",
        ":nth-child(2 of .k)",
        ":host(.l)",
        ".m::slotted(.n)",
        "input:checked + label",
    ]);
    assert_eq!(flags(&ix.classes, "b"), SUBJECT, "a compound in :not() is the element's own");
    assert_eq!(flags(&ix.classes, "c"), ANCESTOR);
    assert_eq!(flags(&ix.classes, "d"), ANCESTOR);
    assert_eq!(flags(&ix.classes, "e"), SUBJECT);
    assert_eq!(flags(&ix.classes, "g"), ANCESTOR, "a complex member of the subject's list places as a rule");
    assert_eq!(flags(&ix.classes, "h"), SUBJECT);
    assert_eq!(flags(&ix.classes, "i"), SUBJECT);
    assert_eq!(flags(&ix.classes, "j"), IN_HAS, ":has() reaches the subjects above (LAT6)");
    assert!(ix.has);
    assert_eq!(
        ix.has_subjects,
        vec![HasSubject { compound: ".i".to_string(), at: SUBJECT, tokens: vec![('.', "j".to_string())], beside: None }]
    );
    assert!(!ix.has_anywhere);
    assert_eq!(flags(&ix.classes, "k") & ANYWHERE, ANYWHERE);
    assert_eq!(flags(&ix.classes, "l") & ANYWHERE, ANYWHERE);
    assert_eq!(flags(&ix.classes, "n") & ANYWHERE, ANYWHERE);
    assert_eq!(flags(&ix.classes, "m"), SUBJECT);
    assert_eq!(flags(&ix.pseudos, "checked"), SIBLING | POSITIONAL);
}

#[test]
fn index_places_complex_list_members_by_their_own_combinators() {
    let ix = index(&[".dark\\:x:is(.dark *)", ".t:where(.u + .v)", ":is(.w .x) .y", "li:nth-child(odd):is(.m .n)"]);
    assert_eq!(flags(&ix.classes, "dark"), ANCESTOR, "{:?}", ix.classes);
    assert_eq!(flags(&ix.classes, "dark:x"), SUBJECT);
    assert_eq!(flags(&ix.classes, "u"), SIBLING | POSITIONAL);
    assert_eq!(flags(&ix.classes, "v"), SUBJECT | POSITIONAL);
    assert_eq!(flags(&ix.classes, "w") & ANYWHERE, ANYWHERE, "left of a combinator: unplaced");
    assert_eq!(flags(&ix.classes, "x") & ANYWHERE, ANYWHERE);
    assert_eq!(flags(&ix.classes, "y"), SUBJECT);
    assert_eq!(flags(&ix.classes, "m"), ANCESTOR | POSITIONAL, "the outer rule's position read carries in");
    assert_eq!(flags(&ix.classes, "n"), SUBJECT | POSITIONAL);
}

#[test]
fn index_decodes_escapes_and_attribute_names() {
    let ix = index(&[".md\\:flex", "[DATA-Mode~=\"a]b\"] .y", "a[href^='#'] .z"]);
    assert_eq!(flags(&ix.classes, "md:flex"), SUBJECT, "{:?}", ix.classes);
    assert_eq!(flags(&ix.classes, "y"), SUBJECT, "a bracket in a quoted value is no bracket");
    assert_eq!(flags(&ix.attributes, "data-mode"), ANCESTOR);
    assert_eq!(flags(&ix.attributes, "href"), ANCESTOR);
    assert_eq!(flags(&ix.classes, "z"), SUBJECT);
    assert!(ix.ids.is_empty(), "a '#' in an attribute value names no id: {:?}", ix.ids);
}

#[test]
fn index_places_unparsed_selectors_anywhere() {
    let ix = index(&[".a:not(.b", "& .c"]);
    assert_eq!(flags(&ix.classes, "a") & ANYWHERE, ANYWHERE);
    assert_eq!(flags(&ix.classes, "c") & ANYWHERE, ANYWHERE);
}

/// Each element's computed style in the view's laid-out tree (its first
/// box), by raw NodeId.
fn styles(engine: &Engine, view: EngineViewId) -> HashMap<usize, ComputedStyle> {
    fn walk(b: &LayoutBox, document: &Document, out: &mut HashMap<usize, ComputedStyle>) {
        if let Some(raw) = b.node_id {
            let element = document.get_node(rustkit_dom::NodeId::new(raw)).is_some_and(|n| n.is_element());
            if element {
                out.entry(raw).or_insert_with(|| (*b.style).clone());
            }
        }
        for child in &b.children {
            walk(child, document, out);
        }
    }
    let state = &engine.views[&view];
    let mut out = HashMap::new();
    walk(state.layout.as_ref().expect("layout"), state.document.as_ref().expect("document"), &mut out);
    out
}

/// The connected elements whose style differs between `before` and
/// `after`: present in both and different, or present in one only while
/// their parent is in both (the top of a subtree that gained or lost its
/// boxes).
fn changed(
    document: &Document,
    before: &HashMap<usize, ComputedStyle>,
    after: &HashMap<usize, ComputedStyle>,
) -> Vec<Rc<Node>> {
    let mut out = Vec::new();
    document.traverse(|n| {
        if !n.is_element() {
            return;
        }
        let raw = n.id.raw();
        let differs = match (before.get(&raw), after.get(&raw)) {
            (Some(a), Some(b)) => !same_computed_style(a, b),
            (None, None) => false,
            _ => n.parent().is_some_and(|p| before.contains_key(&p.id.raw()) && after.contains_key(&p.id.raw())),
        };
        if differs {
            out.push(n.clone());
        }
    });
    out
}

/// Covered by the set, or under a changed parent the set covers: an
/// inherited change found by the restyle carries on to the children
/// (note §3.2).
fn covered(set: &DirtySet, node: &Rc<Node>, changed: &[Rc<Node>]) -> bool {
    set.covers_style(node)
        || node.parent().is_some_and(|p| changed.iter().any(|c| Rc::ptr_eq(c, &p)) && covered(set, &p, changed))
}

const PAGE: &str = "<!DOCTYPE html><html><head><style>\
    body{margin:0;font:16px/20px sans-serif}\
    .on{color:red}\
    #picked{background:yellow}\
    [data-state=open]{height:40px}\
    .dark .item{color:white;background:black}\
    .sel + li{color:green} .sel ~ li{font-weight:bold}\
    li:nth-child(odd){background:#eee}\
    .box:empty{height:7px}\
    .card{padding:4px} .card > .title{font-size:20px}\
    </style></head><body>\
    <div id=wrap>\
      <div id=s1 class=card><div class=title id=t1>Title <b>bold</b></div><p id=p1>Para</p></div>\
      <div id=s2 class=item>Item</div>\
      <div id=theme><span class=item id=i1>a</span><span class=item>b</span></div>\
      <ul id=list><li id=l1>one</li><li id=l2>two</li><li id=l3>three</li><li id=l4>four</li></ul>\
      <div id=e1 class=box></div>\
      <div id=d1 data-state=closed>d</div>\
      <div id=other>o</div>\
    </div></body></html>";

fn load(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 600 }).expect("view");
    engine.load_html(view, page).expect("load_html");
    (engine, view)
}

/// Each element's raw NodeId, by its id attribute.
type ById = HashMap<String, usize>;

/// Run `script` against `page` and check the superset invariant. Returns
/// the set and the NodeId of each element by id, for case checks.
fn check(page: &str, script: &str) -> (DirtySet, ById) {
    check_after(page, "", script)
}

/// [`check`], after a `setup` script that writes nothing to the DOM.
fn check_after(page: &str, setup: &str, script: &str) -> (DirtySet, ById) {
    let (mut engine, view) = load(page);
    if !setup.is_empty() {
        engine.execute_script(view, setup).expect("setup");
    }
    let before = styles(&engine, view);
    engine.execute_script(view, script).expect("script");
    let set = engine.views[&view].last_dirty.clone().expect("the relayout logged a set");
    let after = styles(&engine, view);
    let document = engine.views[&view].document.clone().expect("document");
    let changed = changed(&document, &before, &after);
    let missed: Vec<String> = changed
        .iter()
        .filter(|n| !covered(&set, n, &changed))
        .map(|n| format!("{}#{}", n.tag_name().unwrap_or("?"), n.get_attribute("id").unwrap_or("")))
        .collect();
    assert!(missed.is_empty(), "`{script}` restyled {missed:?} outside {set:?}");
    let mut ids = ById::new();
    document.traverse(|n| {
        if let Some(id) = n.get_attribute("id") {
            ids.entry(id.to_string()).or_insert(n.id.raw());
        }
    });
    (set, ids)
}

fn style_bits(set: &DirtySet) -> usize {
    set.nodes.values().filter(|bits| *bits & (STYLE | SUBTREE_STYLE) != 0).count()
}

#[test]
fn style_attribute_writes_dirty_the_element() {
    let (set, ids) = check(PAGE, "document.getElementById('s1').style.color = 'blue';");
    assert_eq!(set.would_path(), "subtree");
    assert_eq!(set.bits(ids["s1"]), STYLE | PAINT);
    assert_eq!(set.nodes.len(), 1);
    check(PAGE, "document.getElementById('s1').style.height = '50px';");
    check(PAGE, "document.getElementById('s1').removeAttribute('style');");
}

#[test]
fn class_add_and_remove_restyle_the_subject() {
    let (set, ids) = check(PAGE, "document.getElementById('other').classList.add('on');");
    assert_eq!(set.would_path(), "subtree");
    assert_eq!(set.bits(ids["other"]) & STYLE, STYLE);
    check(PAGE, "var o = document.getElementById('other'); o.className = 'on'; o.className = '';");
    // A class no selector names restyles nothing.
    let (set, _) = check(PAGE, "document.getElementById('other').classList.add('unused');");
    assert_eq!(style_bits(&set), 0, "{set:?}");
    assert_eq!(set.would_path(), "subtree");
}

#[test]
fn id_changes_restyle_by_old_and_new_id() {
    let (set, ids) = check(PAGE, "document.getElementById('other').id = 'picked';");
    assert_eq!(set.bits(ids["picked"]) & STYLE, STYLE);
    // Losing the id restyles too.
    let (set, ids) =
        check(&PAGE.replace("<div id=other>", "<div id=picked>"), "document.getElementById('picked').id = 'gone';");
    assert_eq!(set.bits(ids["gone"]) & STYLE, STYLE);
}

#[test]
fn data_attributes_restyle_only_where_a_selector_reads_them() {
    let (set, ids) = check(PAGE, "document.getElementById('d1').setAttribute('data-state', 'open');");
    assert_eq!(set.bits(ids["d1"]) & STYLE, STYLE);
    let (set, _) = check(PAGE, "document.getElementById('d1').setAttribute('data-unread', 'x');");
    assert!(set.nodes.is_empty(), "no selector reads data-unread: {set:?}");
    assert_eq!(set.would_path(), "subtree");
}

#[test]
fn other_attributes_restyle_the_element() {
    let (set, ids) = check(PAGE, "document.getElementById('other').hidden = true;");
    assert_eq!(set.bits(ids["other"]) & (STYLE | BOX), STYLE | BOX);
}

#[test]
fn ancestor_compounds_restyle_the_subtree() {
    let (set, ids) = check(PAGE, "document.getElementById('theme').classList.add('dark');");
    assert_eq!(set.bits(ids["theme"]) & SUBTREE_STYLE, SUBTREE_STYLE);
    check(PAGE, "document.getElementById('s1').classList.remove('card');");
}

#[test]
fn a_complex_is_member_restyles_the_subtree_of_its_ancestor_token() {
    let page = PAGE.replace(".dark .item{", ".item:is(.dark *){");
    let (set, ids) = check(&page, "document.getElementById('theme').classList.add('dark');");
    assert_eq!(set.would_path(), "subtree", "{set:?}");
    assert_eq!(set.bits(ids["theme"]) & SUBTREE_STYLE, SUBTREE_STYLE);
    check_after(&page, "", "document.getElementById('theme').classList.add('dark'); document.getElementById('theme').classList.remove('dark');");
}

#[test]
fn sibling_combinators_restyle_later_siblings() {
    let (set, ids) = check(PAGE, "document.getElementById('l2').classList.add('sel');");
    assert_eq!(set.bits(ids["l3"]) & STYLE, STYLE);
    assert_eq!(set.bits(ids["l4"]) & STYLE, STYLE);
    assert_eq!(set.bits(ids["l1"]), 0, "an earlier sibling is untouched");
}

#[test]
fn inserts_and_removes_restyle_positional_siblings() {
    let (set, ids) = check(
        PAGE,
        "var l = document.getElementById('list'); var n = document.createElement('li'); \
         n.textContent = 'zero'; l.insertBefore(n, l.firstChild);",
    );
    assert_eq!(set.bits(ids["list"]) & (BOX | LAYOUT), BOX | LAYOUT);
    assert_eq!(set.bits(ids["l1"]) & STYLE, STYLE, ":nth-child moves");
    check(PAGE, "var l = document.getElementById('l1'); l.parentNode.removeChild(l);");
    check(PAGE, "document.getElementById('wrap').appendChild(document.getElementById('l2'));");
    check(
        PAGE,
        "var e = document.createElement('div'); e.className = 'on'; \
         document.getElementById('other').appendChild(e);",
    );
}

/// EMPTY-MATCH: a child-list change marks the parent for the `:empty` rules only if the parent matches
/// the compound carrying `:empty` (`.box:empty`: tag, classes, id and attributes, pseudo-classes
/// dropped). A parent that is not a `.box` keeps its style; one that is still restyles.
/// Runs in: `cargo test -p rustkit-engine --lib --features headless restyle_invalidation_tests`.
#[test]
fn a_child_list_change_marks_the_parent_only_if_it_matches_an_empty_compound() {
    let (set, ids) = check(PAGE, "document.getElementById('other').appendChild(document.createElement('b'));");
    assert_eq!(set.bits(ids["other"]) & STYLE, 0, "#other is no `.box`: {set:?}");
    assert_eq!(set.bits(ids["other"]) & (BOX | LAYOUT), BOX | LAYOUT);
    let (set, ids) = check(PAGE, "document.getElementById('other').textContent = '';");
    assert_eq!(set.bits(ids["other"]) & STYLE, 0, "{set:?}");
    // A `.box` flips between empty and not.
    let (set, ids) = check(PAGE, "document.getElementById('e1').appendChild(document.createElement('b'));");
    assert_eq!(set.bits(ids["e1"]) & STYLE, STYLE, "{set:?}");
    let (set, ids) = check(
        &PAGE.replace("<div id=e1 class=box></div>", "<div id=e1 class=box><i>x</i></div>"),
        "var e = document.getElementById('e1'); e.removeChild(e.firstChild);",
    );
    assert_eq!(set.bits(ids["e1"]) & STYLE, STYLE, "{set:?}");
}

/// An `:empty` the index cannot place (a complex `:is()` member) marks every parent that can flip
/// (one that was empty; BODY-CHILDLIST b leaves a parent that keeps a child alone).
#[test]
fn an_unplaceable_empty_rule_still_marks_every_parent() {
    let page = "<!DOCTYPE html><html><head><style>.x:is(.a :empty){color:red}</style></head><body>        <div id=w class=x></div></body></html>";
    let (set, ids) = check(page, "document.getElementById('w').appendChild(document.createElement('s'));");
    assert_eq!(set.bits(ids["w"]) & STYLE, STYLE, "{set:?}");
}

/// POSITIONAL-SCOPE: an insert or remove restyles the parent's other children only where a positional
/// rule (a structural pseudo-class, a `+` or `~` combinator) can match them. `PAGE`'s positional rules
/// name `li` (`li:nth-child(odd)`, `.sel + li`, `.sel ~ li`; `.box:empty` reads children, not siblings): a `div` appended
/// among the divs of `#wrap` leaves the other divs alone.
/// Runs in: `cargo test -p rustkit-engine --lib --features headless restyle_invalidation_tests`.
#[test]
fn an_insert_leaves_siblings_no_positional_rule_can_match() {
    let (set, ids) = check(
        PAGE,
        "var d = document.createElement('div'); d.id = 'added'; document.getElementById('wrap').appendChild(d);",
    );
    for id in ["s1", "s2", "theme", "list", "d1", "other"] {
        assert_eq!(set.bits(ids[id]) & (STYLE | SUBTREE_STYLE), 0, "{id} matches no positional rule: {set:?}");
    }
    assert_eq!(set.bits(ids["added"]) & STYLE, STYLE, "the new element itself is styled");
    assert_eq!(set.bits(ids["wrap"]) & (BOX | LAYOUT), BOX | LAYOUT);
    // A remove too.
    let (set, ids) = check(PAGE, "var o = document.getElementById('other'); o.parentNode.removeChild(o);");
    for id in ["s1", "s2", "theme", "list", "d1"] {
        assert_eq!(set.bits(ids[id]) & (STYLE | SUBTREE_STYLE), 0, "{id}: {set:?}");
    }
}

/// The other side: a sibling a positional rule can match is still restyled, whichever carrier names it.
#[test]
fn an_insert_still_restyles_siblings_a_positional_rule_can_match() {
    // `li:nth-child(odd)`, `.sel + li`: the list's items.
    let (set, ids) = check(
        PAGE,
        "var l = document.getElementById('list'); l.insertBefore(document.createElement('li'), l.firstChild);",
    );
    for id in ["l1", "l2", "l3", "l4"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id}: {set:?}");
    }
    // `.box:empty` reads the box's own children, not its place among siblings: no positional target.
    let (set, ids) = check(PAGE, "document.getElementById('wrap').appendChild(document.createElement('div'));");
    assert_eq!(set.bits(ids["e1"]) & (STYLE | SUBTREE_STYLE), 0, "{set:?}");
    // The right-hand compound of `.p + .q`, and the left-hand carrier of `a:first-child + b`.
    let page = "<!DOCTYPE html><html><head><style>.p + .q{color:red} a:first-child + b{color:blue}        </style></head><body><div id=w><a id=a1>a</a><b id=b1>b</b><i id=i1>i</i><span class=q id=q1>q</span></div>        </body></html>";
    let (set, ids) = check(page, "var w = document.getElementById('w'); w.insertBefore(document.createElement('a'), w.firstChild);");
    for id in ["a1", "b1", "q1"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id} is a carrier or a right-hand compound: {set:?}");
    }
    assert_eq!(set.bits(ids["i1"]) & (STYLE | SUBTREE_STYLE), 0, "<i> is named by no positional rule: {set:?}");
}

/// A positional rule the index cannot place (inside `:has()`, a complex `:is()` member) falls back to
/// every sibling.
#[test]
fn an_unplaceable_positional_rule_still_restyles_every_sibling() {
    let page = "<!DOCTYPE html><html><head><style>.x:is(.a + .b){color:red}</style></head><body>        <div id=w><i id=i1>i</i><u id=u1>u</u></div></body></html>";
    let (set, ids) = check(page, "var w = document.getElementById('w'); w.insertBefore(document.createElement('s'), w.firstChild);");
    assert_eq!(set.bits(ids["i1"]) & STYLE, STYLE, "{set:?}");
    assert_eq!(set.bits(ids["u1"]) & STYLE, STYLE, "{set:?}");
}

/// POSITIONAL-PARENT: a positional rule whose left side is a child combinator (`.sx > a ~ a`, Tailwind's
/// `space-x-N`/`divide-y`) reads position only among the children of a parent that carries `.sx`. Its
/// target (`:not([hidden])` once pseudo-classes are dropped) names nothing, so it matched every sibling
/// of every insert, `<body>` of an append under `<html>` included (yahoo: 87 such rules).
/// Runs in: `cargo test -p rustkit-engine --lib --features headless restyle_invalidation_tests`.
const SPACE_X: &str = "<!DOCTYPE html><html><head><style>    .sx > :not([hidden]) ~ :not([hidden]){margin-left:8px} .dv > :not([hidden]) + :not([hidden]){border-top:1px solid red}    </style></head><body id=bd><div id=out>o</div><div class=sx id=sx><i id=i1>1</i><i id=i2>2</i><i id=i3>3</i></div>    <div class=dv id=dv><i id=j1>1</i><i id=j2>2</i></div></body></html>";

#[test]
fn an_insert_under_a_parent_the_rule_cannot_match_leaves_its_siblings_alone() {
    // Appended under <html>: <body> and <head> are its siblings, and html is no `.sx`.
    let (set, ids) = check(
        SPACE_X,
        "document.documentElement.appendChild(document.createElement('iframe'));",
    );
    assert_eq!(set.full, None, "{set:?}");
    for id in ["bd", "out", "sx", "dv", "i1", "i2", "i3"] {
        assert_eq!(set.bits(ids[id]) & (STYLE | SUBTREE_STYLE), 0, "{id}: {set:?}");
    }
    // Appended under <body>: its children are not `.sx`/`.dv` children either.
    let (set, ids) = check(SPACE_X, "document.body.appendChild(document.createElement('iframe'));");
    for id in ["out", "sx", "dv"] {
        assert_eq!(set.bits(ids[id]) & (STYLE | SUBTREE_STYLE), 0, "{id}: {set:?}");
    }
}

#[test]
fn an_insert_under_a_parent_the_rule_can_match_still_restyles_its_siblings() {
    // An insert at the front: the `~` rule reads what comes before each sibling, so all three change.
    let (set, ids) = check(
        SPACE_X,
        "var s = document.getElementById('sx'); s.insertBefore(document.createElement('i'), s.firstChild);",
    );
    for id in ["i1", "i2", "i3"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id}: {set:?}");
    }
    assert_eq!(set.bits(ids["dv"]) & (STYLE | SUBTREE_STYLE), 0, "the other parent's rule is not this one: {set:?}");
    let (set, ids) = check(SPACE_X, "var d = document.getElementById('dv'); d.insertBefore(document.createElement('i'), d.firstChild);");
    for id in ["j1", "j2"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id}: {set:?}");
    }
    // A removal in the middle: `~` reads what comes before, so only #i3, after the gap, can change.
    let (set, ids) = check(SPACE_X, "var x = document.getElementById('i2'); x.parentNode.removeChild(x);");
    assert_eq!(set.bits(ids["i3"]) & STYLE, STYLE, "{set:?}");
    assert_eq!(set.bits(ids["i1"]) & (STYLE | SUBTREE_STYLE), 0, "#i1 is before the gap: {set:?}");
}

/// A rule with no child-combinator parent keeps reading every sibling, however bare its target: `:first-child`
/// alone names no class, and an insert in front of the first child changes who it matches.
#[test]
fn a_bare_positional_target_without_a_parent_still_restyles_every_sibling() {
    let page = "<!DOCTYPE html><html><head><style>:first-child{color:red} .a ~ :not(.z){color:blue}</style></head>        <body><div id=w><i id=i1>i</i><u id=u1>u</u></div></body></html>";
    let (set, ids) = check(page, "var w = document.getElementById('w'); w.insertBefore(document.createElement('s'), w.firstChild);");
    assert_eq!(set.bits(ids["i1"]) & STYLE, STYLE, "{set:?}");
    assert_eq!(set.bits(ids["u1"]) & STYLE, STYLE, "{set:?}");
}

/// POSITIONAL-DIRECTION: an insert reaches only the siblings its direction can change. A rule that counts
/// from the start (`:first-child`, `:nth-child`, `+`, `~`) is read again only by the siblings after the new
/// node; one that counts from the end (`:last-child`, `:nth-last-child`) only by the siblings before it. An
/// append has none after it: yahoo appends ad iframes after `<body>` under `<html>`, and a bare
/// `:first-child` rule used to restyle `<body>` each time.
/// Runs in: `cargo test -p rustkit-engine --lib --features headless restyle_invalidation_tests`.
const DIRECTION: &str = "<!DOCTYPE html><html><head><style>:first-child{color:red} .e:last-child{color:blue}    .m:nth-last-child(2){color:green} .f:first-child + .g{color:teal}    </style></head><body id=bd><div id=w><i id=i1>1</i><i id=i2 class=e>2</i><i id=i3 class=m>3</i><i id=i4 class=e>4</i></div></body></html>";

/// A start-counting rule alone: an append touches no existing sibling.
const FROM_START_ONLY: &str = "<!DOCTYPE html><html><head><style>:first-child{color:red} .a ~ .b{color:blue}    </style></head><body id=bd><div id=w><i id=i1 class=a>1</i><i id=i2 class=b>2</i></div></body></html>";

#[test]
fn an_append_leaves_the_siblings_a_start_counting_rule_reads_alone() {
    let (set, ids) = check(
        FROM_START_ONLY,
        "document.documentElement.appendChild(document.createElement('iframe'));",
    );
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["bd"]) & (STYLE | SUBTREE_STYLE), 0, "<body> is before the new node: {set:?}");
    let (set, ids) = check(FROM_START_ONLY, "document.getElementById('w').appendChild(document.createElement('i'));");
    for id in ["i1", "i2"] {
        assert_eq!(set.bits(ids[id]) & (STYLE | SUBTREE_STYLE), 0, "{id} precedes the append: {set:?}");
    }
}

#[test]
fn an_append_still_restyles_the_siblings_an_end_counting_rule_reads() {
    let (set, ids) = check(DIRECTION, "document.getElementById('w').appendChild(document.createElement('i'));");
    // `.e:last-child` was on #i4; `.m:nth-last-child(2)` now counts one more from #i3.
    for id in ["i4", "i3"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id}: {set:?}");
    }
}

#[test]
fn an_insert_in_the_middle_restyles_both_directions() {
    let (set, ids) = check(
        DIRECTION,
        "var w = document.getElementById('w'); w.insertBefore(document.createElement('i'), document.getElementById('i3'));",
    );
    // After the new node: the start-counting rules. Before it: the end-counting ones, for what matches them.
    for id in ["i3", "i4"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id} follows the new node: {set:?}");
    }
    assert_eq!(set.bits(ids["i2"]) & STYLE, STYLE, "#i2 is before it and `.e:last-child` is end-counting: {set:?}");
    let (set, ids) = check(
        DIRECTION,
        "var w = document.getElementById('w'); w.insertBefore(document.createElement('i'), w.firstChild);",
    );
    for id in ["i1", "i2", "i3", "i4"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id} follows a prepend: {set:?}");
    }
}

/// POSITIONAL-REMOVALS: a removal (or the old side of a move) carries the element before the gap it left, so
/// it marks the same sides an insert at that place would: start-counting rules for the siblings after the gap,
/// end-counting ones for the siblings before it.
/// Runs in: `cargo test -p rustkit-engine --lib --features headless restyle_invalidation_tests`.
#[test]
fn a_removal_at_the_end_leaves_the_siblings_a_start_counting_rule_reads_alone() {
    let (set, ids) = check(FROM_START_ONLY, "var x = document.getElementById('i2'); x.parentNode.removeChild(x);");
    assert_eq!(set.bits(ids["i1"]) & (STYLE | SUBTREE_STYLE), 0, "#i1 is before the gap: {set:?}");
    // The yahoo shape: a node appended under <html> and taken away again.
    let (set, ids) = check(
        FROM_START_ONLY,
        "var f = document.createElement('iframe'); var h = document.documentElement; h.appendChild(f); h.removeChild(f);",
    );
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["bd"]) & (STYLE | SUBTREE_STYLE), 0, "<body> is before the gap: {set:?}");
}

#[test]
fn a_removal_marks_each_side_by_what_its_rules_read() {
    // The front: everything is after the gap.
    let (set, ids) = check(DIRECTION, "var x = document.getElementById('i1'); x.parentNode.removeChild(x);");
    for id in ["i2", "i3", "i4"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id} follows the gap: {set:?}");
    }
    // The middle: #i2 (`.e:last-child`, end-counting) is before it, #i4 (bare `:first-child`) after; #i1 is
    // before the gap and only start-counting rules name it.
    let (set, ids) = check(DIRECTION, "var x = document.getElementById('i3'); x.parentNode.removeChild(x);");
    for id in ["i2", "i4"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id}: {set:?}");
    }
    assert_eq!(set.bits(ids["i1"]) & (STYLE | SUBTREE_STYLE), 0, "#i1: {set:?}");
}

/// A move is a removal at the old place and an insert at the new one, both under the same parent.
#[test]
fn a_move_marks_the_old_and_the_new_place() {
    let (set, ids) = check(
        DIRECTION,
        "var w = document.getElementById('w'); w.insertBefore(document.getElementById('i4'), w.firstChild);",
    );
    for id in ["i1", "i2", "i3", "i4"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id}: {set:?}");
    }
    let (_set, _ids) = check(DIRECTION, "var w = document.getElementById('w'); w.appendChild(document.getElementById('i1'));");
}

/// The element before the gap left too, in the same batch: its place is unknown, so every sibling stays.
#[test]
fn a_removal_next_to_another_removal_restyles_every_sibling_that_can_match() {
    let (set, ids) = check(
        DIRECTION,
        "var w = document.getElementById('w'); w.removeChild(document.getElementById('i3'));          w.removeChild(document.getElementById('i2'));",
    );
    for id in ["i1", "i4"] {
        assert_eq!(set.bits(ids[id]) & STYLE, STYLE, "{id}: {set:?}");
    }
}

/// A text node counts for no structural pseudo-class: removing one moves no element.
#[test]
fn a_text_removal_moves_no_element() {
    let page = DIRECTION.replace("<i id=i1>1</i>", "t<i id=i1>1</i>");
    let (set, ids) = check(&page, "var w = document.getElementById('w'); w.removeChild(w.firstChild);");
    for id in ["i1", "i2", "i3", "i4"] {
        assert_eq!(set.bits(ids[id]) & (STYLE | SUBTREE_STYLE), 0, "{id}: {set:?}");
    }
}

/// A text node counts for no structural pseudo-class: appending one moves no element.
#[test]
fn a_text_append_moves_no_element() {
    let (set, ids) = check(DIRECTION, "document.getElementById('w').appendChild(document.createTextNode('t'));");
    for id in ["i1", "i2", "i3", "i4"] {
        assert_eq!(set.bits(ids[id]) & (STYLE | SUBTREE_STYLE), 0, "{id}: {set:?}");
    }
}

/// STATE-FLAGS-HAS-LEAK: an attribute write reads a state pseudo-class's places only if the attribute can
/// flip that state. `:disabled` sits inside a `:has()` here, so every write used to restyle `<body>` (the
/// `:has()` subject): a `tabindex`, `title` or `href` write on a button changes no state any rule reads.
/// Runs in: `cargo test -p rustkit-engine --lib --features headless restyle_invalidation_tests`.
const STATE_HAS: &str = "<!DOCTYPE html><html><head><style>body:has(:disabled) .x{color:red} body:has(.p) .x{color:blue}    .x:link{color:green} body:has(:link) .y{color:teal}    </style></head><body id=bd><div class=x id=x1>x</div><div class=y id=y1>y</div>    <input id=in1><button id=b1>b</button><a id=a1 class=x>a</a></body></html>";

#[test]
fn an_attribute_that_flips_no_state_leaves_the_has_subjects_alone() {
    for script in [
        "document.getElementById('b1').setAttribute('tabindex', '0');",
        "document.getElementById('b1').setAttribute('title', 't');",
        "document.getElementById('in1').setAttribute('src', 'x.png');",
        "document.getElementById('b1').setAttribute('fill', 'red');",
    ] {
        let (set, ids) = check(STATE_HAS, script);
        assert_eq!(set.full, None, "`{script}`: {set:?}");
        assert_eq!(set.bits(ids["bd"]) & (STYLE | SUBTREE_STYLE), 0, "`{script}` restyled <body>: {set:?}");
    }
}

/// Each state pseudo-class `state_reads` lists is still reached by the attribute it reads (a row gone too
/// narrow would leave the `:has()` subject stale). Runs in the same filter as the tests above.
#[test]
fn every_attribute_a_state_pseudo_class_reads_reaches_its_has_subject() {
    for (pseudo, attr) in [
        ("disabled", "disabled"),
        ("enabled", "disabled"),
        ("checked", "checked"),
        ("required", "required"),
        ("optional", "required"),
        ("read-only", "readonly"),
        ("read-write", "contenteditable"),
        ("placeholder-shown", "placeholder"),
        ("link", "href"),
        ("any-link", "href"),
        ("lang(en)", "lang"),
        ("dir(rtl)", "dir"),
    ] {
        let page = STATE_HAS.replace(":disabled", &format!(":{pseudo}"));
        let script = format!("document.getElementById('in1').setAttribute('{attr}', 'x');");
        let (set, _) = check(&page, &script);
        assert_eq!(set.full, Some("root_or_body"), ":{pseudo} reads `{attr}`: {set:?}");
    }
}

#[test]
fn an_attribute_that_flips_a_state_still_restyles_the_has_subjects() {
    // Restyling <body> (the `:has()` subject) makes the whole set full.
    // `:disabled` is read through `body:has(:disabled)`.
    let (set, _) = check(STATE_HAS, "document.getElementById('in1').setAttribute('disabled', '');");
    assert_eq!(set.full, Some("root_or_body"), "{set:?}");
    let (set, _) = check(STATE_HAS, "document.getElementById('b1').disabled = true;");
    assert_eq!(set.full, Some("root_or_body"), "{set:?}");
    // `:link` is read through `body:has(:link)`, and by `.x:link` on the anchor itself.
    let (set, _) = check(STATE_HAS, "document.getElementById('a1').setAttribute('href', '/p');");
    assert_eq!(set.full, Some("root_or_body"), "{set:?}");
    // `.x:link` alone: the anchor is restyled, no `:has()` above it.
    let page = STATE_HAS.replace("body:has(:link) .y{color:teal}", "");
    let (set, ids) = check(&page, "document.getElementById('a1').setAttribute('href', '/p');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["a1"]) & STYLE, STYLE, "{set:?}");
}

#[test]
fn text_edits_and_empty() {
    let script = "document.getElementById('p1').firstChild.data = 'Changed text';";
    let (set, ids) = check(&PAGE.replace(".box:empty{height:7px}", ""), script);
    assert_eq!(set.bits(ids["p1"]), LAYOUT, "a text edit restyles nothing");
    // With an `:empty` rule, a parent the rule's compound (`.box`) can match is restyled; `#p1` is not one.
    let (set, ids) = check(PAGE, script);
    assert_eq!(set.bits(ids["p1"]), LAYOUT, "EMPTY-MATCH: the `:empty` compound is matched before the parent is marked");
    let (set, ids) = check(PAGE, "document.getElementById('e1').textContent = 'now full';");
    assert_eq!(set.bits(ids["e1"]) & STYLE, STYLE, ":empty flips");
    check(PAGE, "document.getElementById('e1').appendChild(document.createTextNode('x'));");
}

#[test]
fn inner_html_restyles_the_new_children() {
    let (set, ids) =
        check(PAGE, "document.getElementById('s1').innerHTML = '<div class=title>New</div><span class=on>x</span>';");
    assert_eq!(set.bits(ids["s1"]) & (SUBTREE_STYLE | BOX), SUBTREE_STYLE | BOX);
    check(PAGE, "document.getElementById('theme').innerText = 'plain';");
}

#[test]
fn writes_the_index_cannot_place_are_full() {
    // A `:has()` inside a `:has()`: the index places nothing there.
    let has = PAGE.replace(".on{color:red}", ".on{color:red} .card:has(.title:has(.hot)){color:red}");
    let (set, _) = check(&has, "document.getElementById('p1').classList.add('hot');");
    assert!(set.full.is_some(), "{set:?}");
    // `.dark .item` also sets `background`, more than paint: the body's class is the full path.
    let (set, _) = check(PAGE, "document.body.classList.add('dark');");
    assert_eq!(set.full, Some("root_or_body"));
    // C2X-ROOT-CLASS-PAINT: `.on` sets a colour only, so the body is marked, declared paint.
    let (set, _) = check(PAGE, "document.body.classList.add('on');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.nodes.values().copied().collect::<Vec<_>>(), [STYLE | PAINT | PAINT_DECLARED], "the body alone");
    let (set, _) = check(
        PAGE,
        "var s = document.createElement('style'); s.textContent = '.item{color:blue}'; \
         document.head.appendChild(s);",
    );
    assert_eq!(set.full, Some("sheet"));
    let (set, _) = check(PAGE, "document.querySelector('style').firstChild.data += '#other{color:red}';");
    assert_eq!(set.full, Some("sheet"));
}

/// `:has()` matches, so the anchor's style really changes when a child is
/// added under it or removed from it: the set covers it both ways, scoped
/// to the anchor since LAT6 (it was full).
#[test]
fn a_child_list_write_under_a_has_anchor_covers_the_anchor() {
    let has = PAGE.replace(".on{color:red}", ".on{color:red} .card:has(.hot){color:red}");
    let add = "var e = document.createElement('b'); e.className = 'hot'; e.id = 'hot'; \
               document.getElementById('p1').appendChild(e);";
    let (set, ids) = check(&has, add);
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE);
    let (set, _) = check_after(&has, add, "document.getElementById('hot').remove();");
    assert_eq!(set.full, None, "{set:?}");
    // Without a `:has()` rule the same write stays a subtree restyle.
    let (set, _) = check(PAGE, add);
    assert_eq!(set.full, None);
}

#[test]
fn many_writes_in_one_flush() {
    check(
        PAGE,
        "var ids = ['s1','s2','i1','l1','l3','d1','other','e1']; \
         for (var i = 0; i < ids.length; i++) document.getElementById(ids[i]).style.width = (50 + i) + 'px'; \
         document.getElementById('theme').classList.toggle('dark'); \
         document.getElementById('l3').classList.add('sel');",
    );
}

#[test]
fn checkedness_restyles_state_readers() {
    let page = "<!DOCTYPE html><html><head><style>input:checked + label{color:red}</style></head><body>\
        <div id=w><input id=c type=checkbox><label id=lab>L</label></div></body></html>";
    let (set, ids) = check(page, "document.getElementById('c').checked = true;");
    assert_eq!(set.bits(ids["lab"]) & STYLE, STYLE);
}

/// HAS-CHECKED-PROPERTY: the dirty set of a bare `checked` write (no read in between) covers the `:has()`
/// subject above the control, so the next frame restyles it. Run by the headless engine suite.
#[test]
fn checkedness_restyles_has_subjects() {
    let page = "<!DOCTYPE html><html><head><style>#p:has(input:checked){color:red}</style></head><body>\
        <div id=p><input id=c type=checkbox></div></body></html>";
    let (set, ids) = check(page, "document.getElementById('c').checked = true;");
    assert_eq!(set.bits(ids["p"]) & STYLE, STYLE);
}

/// INDETERMINATE-DEFAULT-PSEUDO: the dirty set of a bare `indeterminate` write covers the `:has()` subject
/// above the checkbox. Run by the headless engine suite.
#[test]
fn indeterminate_write_restyles_has_subjects() {
    let page = "<!DOCTYPE html><html><head><style>#p:has(input:indeterminate){color:red}</style></head><body>\
        <div id=p><input id=c type=checkbox></div></body></html>";
    let (set, ids) = check(page, "document.getElementById('c').indeterminate = true;");
    assert_eq!(set.bits(ids["p"]) & STYLE, STYLE);
}

/// The synthetic page under `websuite/perf/` is about 5k elements, and one
/// tick of its timer variant is 4-8 inline style writes, each a single
/// dirty node.
#[test]
fn synthetic_timer_page_ticks_dirty_a_handful_of_nodes() {
    let page = include_str!("../../../../websuite/perf/restyle-5k/index.html");
    let d = Document::parse_html(page).unwrap();
    let mut elements = 0;
    d.traverse(|n| elements += n.is_element() as usize);
    assert!((4500..6000).contains(&elements), "{elements} elements");
    let timer = include_str!("../../../../websuite/perf/restyle-5k-timer/index.html");
    let setup = timer.rsplit("<script>").next().and_then(|s| s.split("</script>").next()).expect("the timer script");
    let (set, _) = check_after(timer, setup, "tick();");
    assert_eq!(set.would_path(), "subtree", "{set:?}");
    assert!((4..=8).contains(&set.nodes.len()), "a tick writes 4-8 rows: {set:?}");
    assert!(set.nodes.values().all(|bits| *bits == STYLE | PAINT), "{set:?}");
}

// ---------------------------------------------------------------------------
// LAT6 (the owner's flag-on log, 11-05): walmart inserts or removes one element
// every ~280 ms, and each of those writes was `would_path=full
// full_reason=has` because some `:has()` rule was in the sheets. A
// child-list write, or a write to a token a `:has()` argument names, can
// change only the `:has()` subjects above the written node: those
// ancestors the compound carrying the `:has()` can match.
// ---------------------------------------------------------------------------

fn with_rule(rule: &str) -> String {
    PAGE.replace(".on{color:red}", &format!(".on{{color:red}} {rule}"))
}

const ADD_HOT: &str = "var e = document.createElement('b'); e.className = 'hot'; e.id = 'hot'; \
                       document.getElementById('p1').appendChild(e);";

#[test]
fn a_child_list_write_under_a_has_subject_restyles_the_subject() {
    let has = with_rule(".card:has(.hot){color:red}");
    let (set, ids) = check(&has, ADD_HOT);
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE, "the card is the subject above the write");
    assert_eq!(set.bits(ids["wrap"]), 0, "#wrap is no .card");
    // The card, the new element and the parent (the sheet reads `:empty`).
    assert!(style_bits(&set) <= 3, "{set:?}");
    let (set, ids) = check_after(&has, ADD_HOT, "document.getElementById('hot').remove();");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE);
}

#[test]
fn a_class_a_has_argument_names_restyles_the_subjects_above_it() {
    let has = with_rule(".card:has(.hot){color:red}");
    let (set, ids) = check(&has, "document.getElementById('p1').classList.add('hot');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE);
    // Off a card, nothing a `:has()` reads changed.
    let (set, ids) = check(&has, "document.getElementById('other').classList.add('hot');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]), 0);
}

/// The subject sits left of a combinator: what is under it is restyled.
#[test]
fn a_has_subject_left_of_a_combinator_restyles_its_subtree() {
    let has = with_rule(".card:has(.hot) .title{color:red} .card:has(.hot) + .item{color:blue}");
    let (set, ids) = check(&has, ADD_HOT);
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]) & SUBTREE_STYLE, SUBTREE_STYLE, "the title under the card");
    assert_eq!(set.bits(ids["s2"]) & STYLE, STYLE, "the item after the card");
    check_after(&has, ADD_HOT, "document.getElementById('hot').remove();");
}

/// A relative selector that starts with `+` or `~` names a subject beside
/// the ancestors, an earlier sibling of the written node or of one of its
/// ancestors (HAS-SCOPE): those siblings are restyled, not the page.
#[test]
fn a_sibling_has_argument_that_goes_on_through_siblings_still_reaches_its_subject() {
    // `+ li + .hot`: the written node is two siblings after #l1.
    let has = with_rule("#l1:has(+ li + .hot){color:red}");
    check(&has, "document.getElementById('l3').classList.add('hot');");
    let has = with_rule("#l1:has(+ li ~ .hot){color:red}");
    check(&has, "document.getElementById('l4').classList.add('hot');");
}

#[test]
fn a_sibling_relative_has_restyles_the_earlier_siblings() {
    let has = with_rule(".title:has(+ .hot){color:red}");
    // `.title` is the sibling just before #p1.
    let (set, ids) = check(&has, "document.getElementById('p1').classList.add('hot');");
    assert_eq!(set.full, None, "{set:?}");
    let title = ids["t1"];
    assert_eq!(set.bits(title) & STYLE, STYLE, "the title is beside the node that became .hot");
    // Off a title, nothing a `:has(+ .hot)` reads changed.
    let (set, _) = check(&has, "document.getElementById('other').classList.add('hot');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(title), 0, "no .title precedes #other");
    // An element inserted beside the title makes it match.
    let (set, _) = check(
        &has,
        "var b = document.createElement('b'); b.className = 'hot'; \
         var s = document.getElementById('s1'); s.insertBefore(b, document.getElementById('p1'));",
    );
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(title) & STYLE, STYLE, "the title now has a .hot next to it");
    let (set, _) = check_after(
        &has,
        "var b = document.createElement('b'); b.className = 'hot'; b.id = 'hot'; \
         var s = document.getElementById('s1'); s.insertBefore(b, document.getElementById('p1'));",
        "document.getElementById('hot').remove();",
    );
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(title) & STYLE, STYLE, "and loses it when it goes");
    // ADD_HOT writes inside #p1: a sibling of an ancestor, still scoped.
    let (set, _) = check(&has, ADD_HOT);
    assert_eq!(set.full, None, "{set:?}");
    // A `~` argument reaches every earlier sibling.
    let general = with_rule(".title:has(~ .hot){color:red}");
    let (set, _) = check(&general, "document.getElementById('p1').classList.add('hot');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(title) & STYLE, STYLE);
}

/// A rule's `:has()` is read for its own argument only (HAS-SCOPE): a write to
/// a token another rule's `:has()` names does not restyle this rule's subjects.
#[test]
fn each_has_rule_reads_only_its_own_arguments() {
    let has = with_rule(".card:has(.hot){color:red} .item:has(.cold){color:blue}");
    let (set, ids) = check(&has, "document.getElementById('p1').classList.add('cold');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]), 0, "the card's :has() reads .hot, not .cold");
    let (set, ids) = check(&has, "document.getElementById('p1').classList.add('hot');");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE, "the card's own argument");
    // The same for attributes and ids.
    let attr = with_rule(".card:has([data-a]){color:red} .item:has(#only){color:blue}");
    let (set, ids) = check(&attr, "document.getElementById('p1').setAttribute('data-a', '1');");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE);
    let (set, ids) = check(&attr, "document.getElementById('p1').id = 'only';");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.bits(ids["s1"]), 0, "the card does not read #only");
}

/// The #1669 rule: a `:has()` on `.ymp-portal` or `role=dialog` must fire when
/// the element is added, removed, or comes in (or goes out) inside a subtree.
#[test]
fn has_rules_on_portals_and_dialogs_fire_in_inserted_and_removed_subtrees() {
    for (arg, element) in
        [(".ymp-portal", "<i class=ymp-portal id=hot></i>"), ("[role=dialog]", "<i role=dialog id=hot></i>")]
    {
        let has = with_rule(&format!(".card:has({arg}){{color:red}}"));
        let wrap = format!("<div id=outer><u>{element}</u></div>");
        let insert = format!("document.getElementById('p1').insertAdjacentHTML('beforeend', '{wrap}');");
        let (set, ids) = check(&has, &insert);
        assert_eq!(set.full, None, "{arg}: {set:?}");
        assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE, "{arg}: the card gains a match inside an inserted subtree");
        let (set, ids) = check_after(&has, &insert, "document.getElementById('outer').remove();");
        assert_eq!(set.full, None, "{arg}: {set:?}");
        assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE, "{arg}: and loses it inside a removed subtree");
        // The element itself, added and removed.
        let add = format!("document.getElementById('p1').insertAdjacentHTML('beforeend', '{element}');");
        let (set, ids) = check(&has, &add);
        assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE, "{arg}: added");
        let (set, ids) = check_after(&has, &add, "document.getElementById('hot').remove();");
        assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE, "{arg}: removed");
    }
    // The class and the attribute written on an element already there.
    let has = with_rule(".card:has(.ymp-portal){color:red} .card:has([role=dialog]){color:blue}");
    let (set, ids) = check(&has, "document.getElementById('p1').className = 'ymp-portal';");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE);
    let (set, ids) = check(&has, "document.getElementById('p1').setAttribute('role', 'dialog');");
    assert_eq!(set.bits(ids["s1"]) & STYLE, STYLE);
}

/// Walmart's shape: a 280 ms timer inserts and removes one badge on one of
/// 200 cards whose sheet has a `:has()` rule. Each tick's relayout is a
/// subtree restyle of the card and the badge, and the rule follows it.
#[test]
fn a_timer_toggling_one_node_under_a_has_rule_dirties_its_card() {
    let mut html = String::from(
        "<!DOCTYPE html><html><head><style>body{margin:0;font:14px/18px sans-serif}\
         .card{padding:4px;border:1px solid #ccc;color:black} .card:has(.badge){color:rgb(200, 0, 0)}\
         </style></head><body><div id=grid>",
    );
    for i in 0..200 {
        html.push_str(&format!("<div class=card id=c{i}><span>card {i}</span></div>"));
    }
    html.push_str(
        "</div><script>setInterval(function () { var c = document.getElementById('c7'); \
         var b = c.querySelector('.badge'); if (b) { b.remove(); } else { b = document.createElement('i'); \
         b.className = 'badge'; b.textContent = 'new'; c.appendChild(b); } }, 280);</script></body></html>",
    );
    let (mut engine, view) = load(&html);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let colour = |engine: &mut Engine| {
        engine.execute_script(view, "String(getComputedStyle(document.getElementById('c7')).color)").expect("script")
    };
    let card = {
        let document = engine.views[&view].document.clone().expect("document");
        document.get_element_by_id("c7").expect("c7").id.raw()
    };
    for (tick, want) in [(1, "rgb(200, 0, 0)"), (2, "rgb(0, 0, 0)"), (3, "rgb(200, 0, 0)")] {
        let timers = |engine: &Engine| engine.relayout_stats(view).expect("view").by_first_cause.get("timer");
        let before = timers(&engine);
        rt.block_on(engine.pump_live(view, 300));
        assert_eq!(timers(&engine), before + 1, "tick {tick}: one timer relayout");
        let set = engine.views[&view].last_dirty.clone().expect("a set");
        assert_eq!(set.would_path(), "subtree", "tick {tick}: {set:?}");
        assert_eq!(set.bits(card) & STYLE, STYLE, "tick {tick}: the card is the subject");
        assert!(style_bits(&set) <= 2, "tick {tick}: the card and the badge, not the page: {set:?}");
        assert!(colour(&mut engine).contains(want), "tick {tick}: {}", colour(&mut engine));
    }
}

// SHADOW-SCOPED-DIRTYSET (microsoft: 118 of 121 forced builds went full=shadow; 74% of written
// and 97% of inserted elements are inside Lit shadow trees). A write inside a shadow tree is
// placed by that tree's own rules, and the host side (`:host(...)`, `::slotted(...)`) is asked
// for a write on a host or on an element slotted into one. Slot assignment and parts stay full.

/// The tree's nodes, shadow trees included (a host's shadow tree after its children).
fn shadow_including(node: &Rc<Node>, out: &mut Vec<Rc<Node>>) {
    out.push(node.clone());
    for child in node.children() {
        shadow_including(&child, out);
    }
    if let Some(root) = node.shadow_root() {
        shadow_including(&root, out);
    }
}

/// The flat tree's parent: a slotted node's slot, a shadow tree's top node's host.
fn flat_parent_of(node: &Rc<Node>) -> Option<Rc<Node>> {
    let parent = node.parent()?;
    if parent.shadow_root().is_some() {
        return node.assigned_slot();
    }
    if parent.is_shadow_root() {
        return parent.shadow_host();
    }
    Some(parent)
}

/// [`check`] for shadow trees: every element whose style changed, shadow trees included, is
/// covered by the set (marked, under a marked SUBTREE_STYLE ancestor through hosts, or under a
/// changed parent the set covers, in the flat tree).
fn check_shadow(page: &str, script: &str) -> (DirtySet, ById) {
    let (mut engine, view) = load(page);
    let before = styles(&engine, view);
    engine.execute_script(view, script).expect("script");
    let set = engine.views[&view].last_dirty.clone().expect("the relayout logged a set");
    let after = styles(&engine, view);
    let document = engine.views[&view].document.clone().expect("document");
    let mut all = Vec::new();
    shadow_including(document.root(), &mut all);
    let differs = |n: &Rc<Node>| {
        let raw = n.id.raw();
        match (before.get(&raw), after.get(&raw)) {
            (Some(a), Some(b)) => !same_computed_style(a, b),
            (None, None) => false,
            _ => flat_parent_of(n).is_some_and(|p| before.contains_key(&p.id.raw()) && after.contains_key(&p.id.raw())),
        }
    };
    let changed: Vec<Rc<Node>> = all.iter().filter(|n| n.is_element() && differs(n)).cloned().collect();
    fn under(set: &DirtySet, node: &Rc<Node>) -> bool {
        let mut at = node.parent().or_else(|| node.shadow_host());
        while let Some(p) = at {
            if set.bits(p.id.raw()) & SUBTREE_STYLE != 0 {
                return true;
            }
            at = p.parent().or_else(|| p.shadow_host());
        }
        false
    }
    // A changed flat ancestor the set covers carries the change down; one with no box (a slot,
    // `display: contents`) has no style in the maps, so the walk passes over it.
    fn covered(set: &DirtySet, node: &Rc<Node>, changed: &[Rc<Node>], boxed: &dyn Fn(&Rc<Node>) -> bool) -> bool {
        if set.full.is_some() || set.bits(node.id.raw()) & STYLE != 0 || under(set, node) {
            return true;
        }
        let mut up = flat_parent_of(node);
        while let Some(p) = up {
            if changed.iter().any(|c| Rc::ptr_eq(c, &p)) {
                return covered(set, &p, changed, boxed);
            }
            if boxed(&p) {
                return false;
            }
            if set.bits(p.id.raw()) & STYLE != 0 {
                return true;
            }
            up = flat_parent_of(&p);
        }
        false
    }
    let boxed = |n: &Rc<Node>| before.contains_key(&n.id.raw()) || after.contains_key(&n.id.raw());
    let missed: Vec<String> = changed
        .iter()
        .filter(|n| !covered(&set, n, &changed, &boxed))
        .map(|n| format!("{}#{}", n.tag_name().unwrap_or("?"), n.get_attribute("id").unwrap_or("")))
        .collect();
    assert!(missed.is_empty(), "`{script}` restyled {missed:?} outside {set:?}");
    let mut ids = ById::new();
    for n in &all {
        if let Some(id) = n.get_attribute("id") {
            ids.entry(id.to_string()).or_insert(n.id.raw());
        }
    }
    (set, ids)
}

const SHADOW_PAGE: &str = "<!DOCTYPE html><html><head><style>body{margin:0} x-card{display:block}</style></head><body>\
    <div id=wrap><x-card id=card class=plain><span id=sl slot=t>slotted</span><b id=lb>light</b></x-card><p id=after>after</p></div>\
    <script>var root = document.getElementById('card').attachShadow({mode: 'open'}); root.innerHTML = '<style>\
    :host{display:block} :host(.big) .t{font-size:30px} .t{color:blue} .t.on{color:red} .row + .row{margin-top:3px} \
    ::slotted(.hot){color:green} .bx:empty{height:5px} .pad{padding:2px}</style>\
    <div class=t id=t><slot name=t id=slot></slot></div><div class=row id=r1>1</div><div class=row id=r2>2</div>\
    <div class=bx id=bx></div><p id=plain>p</p><slot id=rest></slot>';\
    function $(id) { return document.getElementById('card').shadowRoot.getElementById(id); }</script></body></html>";

fn not_full(set: &DirtySet, what: &str) {
    assert!(set.full.is_none(), "{what}: {set:?}");
}

#[test]
fn a_class_write_inside_a_shadow_tree_restyles_by_the_trees_rules() {
    let (set, ids) = check_shadow(SHADOW_PAGE, "$('t').classList.add('on');");
    not_full(&set, "a class the tree's sheet names");
    assert_eq!(set.bits(ids["t"]) & STYLE, STYLE);
    let (set, _) = check_shadow(SHADOW_PAGE, "$('plain').classList.add('unused');");
    not_full(&set, "a class no rule names");
    assert_eq!(style_bits(&set), 0, "{set:?}");
    let (set, _) = check_shadow(SHADOW_PAGE, "$('plain').classList.add('pad');");
    not_full(&set, "pad");
}

#[test]
fn inserts_text_and_style_inside_a_shadow_tree_are_placed() {
    let (set, _) = check_shadow(SHADOW_PAGE, "var d = document.createElement('div'); d.className = 'row'; $('r2').before(d);");
    not_full(&set, "an insert between the rows");
    let (set, _) = check_shadow(SHADOW_PAGE, "$('bx').appendChild(document.createTextNode('x'));");
    not_full(&set, "text into an :empty box");
    let (set, _) = check_shadow(SHADOW_PAGE, "$('plain').style.color = 'red';");
    not_full(&set, "an inline style");
    let (set, _) = check_shadow(SHADOW_PAGE, "$('r1').firstChild.data = 'one';");
    not_full(&set, "a text write");
}

#[test]
fn a_class_write_on_a_host_restyles_through_its_host_rules() {
    let (set, ids) = check_shadow(SHADOW_PAGE, "document.getElementById('card').classList.add('big');");
    not_full(&set, ":host(.big)");
    assert_eq!(set.bits(ids["card"]) & SUBTREE_STYLE, SUBTREE_STYLE);
    let (set, _) = check_shadow(SHADOW_PAGE, "document.getElementById('card').classList.add('unread');");
    not_full(&set, "a class neither side reads");
}

#[test]
fn a_class_write_on_a_slotted_element_restyles_through_slotted_rules() {
    let (set, ids) = check_shadow(SHADOW_PAGE, "document.getElementById('sl').classList.add('hot');");
    not_full(&set, "::slotted(.hot)");
    assert_eq!(set.bits(ids["sl"]) & STYLE, STYLE);
}

/// Slot assignment, slots and parts stay on the full path.
#[test]
fn slot_assignment_and_parts_stay_full() {
    for script in [
        "document.getElementById('sl').setAttribute('slot', 'other');",
        "document.getElementById('card').appendChild(document.createElement('i'));",
        "$('slot').setAttribute('name', 'u');",
        "$('t').appendChild(document.createElement('slot'));",
        "$('plain').setAttribute('part', 'p');",
        // All children replaced: what left is unknown (it may have held a slot).
        "$('bx').textContent = 'x';",
    ] {
        let (set, _) = check_shadow(SHADOW_PAGE, script);
        assert_eq!(set.full, Some("shadow"), "{script}");
    }
}

/// R1 3 (#1779): a class write inside a shadow tree, on an ancestor of a nested host whose
/// sheet has `:host-context()`, restyles the nested host.
#[test]
fn a_class_write_above_a_nested_host_reaches_its_host_context_rules() {
    let page = "<!DOCTYPE html><html><head><style>body{margin:0}</style></head><body><div id=outer></div>\
        <script>var a = document.getElementById('outer').attachShadow({mode: 'open'}); \
        a.innerHTML = '<div class=theme id=theme><x-b id=xb>b</x-b></div>'; \
        a.getElementById('xb').attachShadow({mode: 'open'}).innerHTML = \
        '<style>:host{display:block;color:rgb(0,0,0)} :host-context(.dark){color:rgb(255,255,255)}</style><slot></slot>'; \
        function $(id) { return document.getElementById('outer').shadowRoot.getElementById(id); }</script></body></html>";
    let script = "$('theme').classList.add('dark');";
    check_shadow(page, script);
    // What was laid out, not a fresh `getComputedStyle`: a set that misses x-b keeps its old style.
    let (mut engine, view) = load(page);
    engine.execute_script(view, script).expect("script");
    let document = engine.views[&view].document.clone().expect("document");
    let mut all = Vec::new();
    shadow_including(document.root(), &mut all);
    let xb = all.iter().find(|n| n.get_attribute("id").as_deref() == Some("xb")).expect("x-b");
    let laid = styles(&engine, view);
    assert_eq!(
        laid[&xb.id.raw()].color,
        rustkit_css::Color::from_rgb(255, 255, 255),
        ":host-context(.dark) applies in the layout after the write"
    );
}

#[test]
fn a_root_or_body_full_names_the_write_that_caused_it() {
    // `.dark .item` sets more than paint: the body's class write is the full path, and says so.
    let (set, _) = check(PAGE, "document.getElementById('p1').textContent = 'x'; document.body.classList.add('dark');");
    assert_eq!(set.full, Some("root_or_body"));
    assert_eq!(set.root_write.as_deref(), Some("body:attribute:class"), "{set:?}");
    // A style write on <html> names the element and the kind, never the value.
    let (set, _) = check(PAGE, "document.documentElement.style.color = 'red';");
    assert_eq!(set.full, Some("root_or_body"));
    assert_eq!(set.root_write.as_deref(), Some("html:style:style"), "{set:?}");
    // No root write, no name.
    let (set, _) = check(PAGE, "document.getElementById('p1').textContent = 'x';");
    assert_eq!(set.root_write, None);
}

/// BODY-CHILDLIST (c): a write that replaces the children of body (`innerHTML`, `textContent`,
/// `replaceChildren`) restyles the new children, not the whole page. Every child is new, so each
/// is marked on its own; body itself is not (a root or body mark is the full path). Run by the
/// headless engine suite, which `check` also holds to cover every style that changed.
#[test]
fn replacing_the_children_of_body_restyles_the_new_children_not_the_page() {
    let (set, ids) = check(PAGE, "document.body.innerHTML = '<p id=\"n\">new</p><div id=\"m\">more</div>';");
    assert_eq!(set.full, None, "{set:?}");
    assert_eq!(set.root_write, None);
    let n = ids["n"];
    assert!(set.bits(n) & STYLE != 0 && set.bits(n) & SUBTREE_STYLE != 0, "the new child is restyled: {set:?}");
    let (set, _) = check(PAGE, "document.body.replaceChildren(document.createElement('section'));");
    assert_eq!(set.full, None, "{set:?}");
}

/// BODY-CHILDLIST (c), review hold: a write that replaces body's children and takes a `<style>` or `<link>`
/// away (it sat inside body) changes rules for the whole page, `html` included, so it stays the full path.
/// The old children are gone by flush time; the write's record says one held a sheet owner. Run by the
/// headless engine suite, whose `check` also fails if html is restyled outside the set.
#[test]
fn replacing_body_children_that_held_a_stylesheet_is_still_the_full_path() {
    let page = "<!DOCTYPE html><html><body><style>html{color:rgb(255,0,0)}</style><p id=\"p1\">old</p></body></html>";
    for write in [
        "document.body.innerHTML = '<p id=\"n\">new</p>';",
        "document.body.textContent = 'x';",
    ] {
        let (set, _) = check(page, write);
        assert_eq!(set.full, Some("sheet"), "{write}: {set:?}");
    }
}

/// BODY-CHILDLIST (b): a rule that reads `:empty` on any element (`:empty{display:none}`) does not
/// make an append to body the full path when body keeps a child this flush did not touch: it was
/// not empty before and is not now. A body that was empty and gets its first child still restyles.
#[test]
fn an_append_to_a_body_that_keeps_a_child_is_not_the_full_path_under_an_empty_rule() {
    let page = "<!DOCTYPE html><html><head><style>:empty{display:none} p{color:red}</style></head>\
                <body><p id=\"p1\">a</p></body></html>";
    let (set, _) = check(page, "var x = document.createElement('div'); x.id = 'x'; document.body.appendChild(x);");
    assert_eq!(set.full, None, "{set:?}");
    // An empty body gaining its first child: `:empty` stops matching it, so it is restyled.
    let empty = "<!DOCTYPE html><html><head><style>body:empty{display:none}</style></head><body></body></html>";
    let (set, _) = check(empty, "document.body.appendChild(document.createElement('div'));");
    assert_eq!(set.full, Some("root_or_body"), "{set:?}");
}

/// BODY-CHILDLIST: a child-list write that still makes the root_or_body full path names which of the
/// three ways did it (`full_path=` of the relayout log line): `a` a `:has()` subject on html or body,
/// `b` an `:empty` rule on a parent that was empty, `c` a write that replaced html's children.
/// Run by the headless engine suite.
#[test]
fn a_child_list_full_names_the_path_that_caused_it() {
    let page = |css: &str| {
        format!("<!DOCTYPE html><html><head><style>{css}</style></head><body><p id=\"p1\">a</p></body></html>")
    };
    let add = "var x = document.createElement('div'); document.body.appendChild(x);";
    let (set, _) = check(&page("body:has(.modal){overflow:hidden}"), add);
    assert_eq!((set.full, set.full_path), (Some("root_or_body"), Some("a")), "{set:?}");
    let (set, _) = check("<!DOCTYPE html><html><head><style>body:empty{display:none}</style></head><body></body></html>",
        "document.body.appendChild(document.createElement('div'));");
    assert_eq!((set.full, set.full_path), (Some("root_or_body"), Some("b")), "{set:?}");
    // No child-list cause, no path.
    let (set, _) = check(PAGE, "document.body.classList.add('dark');");
    assert_eq!(set.full_path, None, "{set:?}");
}
