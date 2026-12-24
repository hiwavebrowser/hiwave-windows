use super::*;
use rustkit_layout::{Dimensions, DisplayList, Rect};

fn engine() -> Engine {
    Engine::new(EngineConfig::default()).expect("engine")
}

/// Repeats (list items, their links, the notes) next to everything that
/// must keep two look-alikes apart: a parent with another font size, an
/// inline style, a positional rule, a `hidden` attribute, a custom
/// property set on one parent only.
const PAGE: &str = r#"<!DOCTYPE html><html><head><style>
    :root { --accent: #c00; }
    html { font-size: 15px; line-height: 1.4; }
    body { margin: 0; font-family: sans-serif; }
    ul li { padding: 2px 4px; color: var(--accent); }
    ul li a { font-size: 1.2em; text-decoration: none; border-left: 0.5em solid; }
    li:nth-child(2n) { background: #eee; }
    #big { font-size: 30px; }
    #green { --accent: #080; }
    .note { margin: 1em; padding: 3px; }
    div.gone { display: block; }
    </style></head><body>
    <ul><li><a href="/1">one</a></li><li><a href="/2">two</a></li><li><a href="/3">three</a></li><li><a href="/4">four</a></li></ul>
    <ul id="big"><li><a href="/5">five</a></li><li><a href="/6">six</a></li><li><a href="/7">seven</a></li></ul>
    <ul id="green"><li><a href="/8">eight</a></li><li><a href="/9">nine</a></li><li><a href="/10">ten</a></li></ul>
    <p class="note">a</p><p class="note" style="color: green">b</p><p class="note">c</p>
    <div hidden>unseen</div><div>seen</div><div class="gone" hidden>shown anyway</div>
    </body></html>"#;

struct Mode;

impl Mode {
    fn set(mode: StyleShareMode) -> Self {
        STYLE_SHARE_TEST_MODE.with(|m| m.set(Some(mode)));
        Mode
    }
}

impl Drop for Mode {
    fn drop(&mut self) {
        STYLE_SHARE_TEST_MODE.with(|m| m.set(None));
    }
}

/// The page's display list under `mode`, and the build's
/// (hits, misses, mismatches, parent mismatches).
fn paint(e: &Engine, mode: StyleShareMode) -> (String, (usize, usize, usize, usize)) {
    paint_page(e, PAGE, mode)
}

fn paint_page(e: &Engine, page: &str, mode: StyleShareMode) -> (String, (usize, usize, usize, usize)) {
    let _mode = Mode::set(mode);
    STYLE_SHARE_LAST.with(|l| l.set((0, 0, 0, 0)));
    MATCH_SHARE_LAST.with(|l| l.set((0, 0, 0)));
    let d = Document::parse_html(page).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    root.layout(&cb);
    let painted = DisplayList::build(&root)
        .commands
        .iter()
        .map(|c| format!("{c:?}"))
        .collect::<Vec<_>>()
        .join("\n");
    (painted, STYLE_SHARE_LAST.with(|l| l.get()))
}

/// Look-alikes that match different rules: an ancestor's class, an
/// ancestor's id a rule names (next to one no rule names), an own id a
/// rule names, attribute values on either side of an operator test,
/// position, an earlier sibling, emptiness and form state.
const MATCH_PAGE: &str = r#"<!DOCTYPE html><html><head><style>
    body { margin: 0; font-family: sans-serif; }
    li { padding: 1px; }
    .dark li { background: #222; color: #fff; }
    #second li { border-left: 3px solid #00f; }
    li:first-child { font-weight: bold; }
    li + li { margin-top: 2px; }
    a[href^="http"] { color: #080; }
    a[href$=".pdf"] { background: #fc0; }
    #named { background: #ff0; }
    p:empty { height: 7px; background: #f0f; }
    input:checked { margin-left: 11px; }
    [data-kind] { padding-left: 9px; }
    [data-kind="b"] { padding-left: 19px; }
    </style></head><body>
    <ul><li><a href="/a">a</a></li><li><a href="/b">b</a></li><li><a href="http://x/c">c</a></li><li><a href="/d.pdf">d</a></li><li><a href="/e">e</a></li></ul>
    <ul class="dark"><li>f</li><li>g</li><li>h</li></ul>
    <ul id="second"><li>i</li><li>j</li><li>k</li></ul>
    <ul id="third"><li>l</li><li>m</li><li>n</li></ul>
    <div id="named">o</div><div id="other">p</div><div id="another">q</div>
    <p></p><p>r</p><p>s</p>
    <span data-kind="a">t</span><span data-kind="b">u</span><span data-kind="a">v</span><span data-other="a">w</span>
    <input type="checkbox" checked><input type="checkbox"><input type="text" checked><input type="checkbox">
    </body></html>"#;

fn match_share_last() -> (usize, usize, usize) {
    MATCH_SHARE_LAST.with(|l| l.get())
}

#[test]
fn shared_matches_paint_what_a_full_cascade_paints() {
    let e = engine();
    for page in [MATCH_PAGE, PAGE] {
        let (full, _) = paint_page(&e, page, StyleShareMode::Off);
        assert_eq!(match_share_last(), (0, 0, 0), "an unshared build shares no matches");
        let (styles_only, _) = paint_page(&e, page, StyleShareMode::StyleOnly);
        assert_eq!(match_share_last(), (0, 0, 0), "`style` shares no matches");
        let (shared, _) = paint_page(&e, page, StyleShareMode::Share);
        let (hits, misses, _) = match_share_last();
        let (verified, _) = paint_page(&e, page, StyleShareMode::Verify);
        let (verify_hits, verify_misses, mismatches) = match_share_last();

        assert!(hits > 0 && misses > 0, "{hits} shared, {misses} matched");
        assert_eq!((verify_hits, verify_misses), (hits, misses));
        assert_eq!(mismatches, 0);
        assert_eq!(styles_only, full);
        assert_eq!(shared, full);
        assert_eq!(verified, full);
    }
}

#[test]
fn the_match_key_tells_look_alikes_apart() {
    let e = engine();
    paint_page(&e, MATCH_PAGE, StyleShareMode::Share);
    // Matched afresh (19): each of the four lists (no id, a class, a
    // named id, an unnamed id); the first item under the plain, the
    // dark and the `#second` list; the `/a`, `http:` and `.pdf` links;
    // `#named` and `#other`; the first paragraph; the first `a` and the
    // `b` kind and `data-other`; the checked checkbox, the unchecked
    // one and the checked text input.
    // Shared (18): the other items of those three lists (4, 2, 2) and
    // all three under `#third`, whose chain is the plain list's; the
    // `/b` and `/e` links; `#another`; two paragraphs (`:empty` is
    // matched for each); the second `a` kind; the last checkbox.
    // `html` and `body` are styled outside any chain scope.
    let (hits, misses, _) = match_share_last();
    assert_eq!((hits, misses), (18, 19));
}

fn reads_of(selectors: &[&str]) -> (SelectorReads, Vec<bool>) {
    let mut reads = SelectorReads::default();
    let positional = selectors
        .iter()
        .map(|s| reads.note(&SelectorMatcher.prepared_selector(s)))
        .collect();
    (reads, positional)
}

#[test]
fn a_rule_that_reads_siblings_position_or_children_is_never_shared() {
    let positional = [
        "li:first-child",
        "li:nth-of-type(2n)",
        "p:empty",
        "a + b",
        "a ~ b",
        "a + b c",
        "div :not(:last-child)",
        "ul :is(.a, .b:only-child)",
        ".x, li:last-child",
        "textarea:placeholder-shown",
    ];
    let (_, flags) = reads_of(&positional);
    for (selector, flag) in positional.iter().zip(flags) {
        assert!(flag, "{selector} reads more than the key holds");
    }

    let plain = [
        "*",
        ":root",
        "#a",
        ".a.b",
        "div p",
        "ul > li.x",
        "a:link",
        "a:hover",
        "input:checked",
        "a[href^=\"http\"]",
        "div:not(.a, #b)",
        ":is(h1, h2) span",
        ".x, .y z",
    ];
    let (_, flags) = reads_of(&plain);
    for (selector, flag) in plain.iter().zip(flags) {
        assert!(!flag, "{selector} reads only the element and its ancestors");
    }
}

#[test]
fn the_key_holds_what_the_selectors_read_of_an_attribute() {
    let (reads, _) = reads_of(&[
        "#top li",
        "div#own",
        ":is(#listed, .x) a",
        "span:not(#denied)",
        "a[href^=\"http\"]",
        "a[href$=\".pdf\"]",
        "[title]",
    ]);
    for id in ["top", "own", "listed", "denied"] {
        assert!(reads.ids.contains(id), "{id} is named");
    }
    let attributes = |pairs: &[(&str, &str)]| -> rustkit_dom::AttrMap {
        pairs.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    };
    let key = |pairs: &[(&str, &str)]| reads.key(1, "a", &attributes(pairs));

    // Values no selector reads do not split the key; their names do.
    assert_eq!(key(&[("href", "/a"), ("title", "x")]), key(&[("href", "/b"), ("title", "y")]));
    assert_ne!(key(&[("href", "/a"), ("title", "x")]), key(&[("href", "/a")]));
    // Either side of an operator test.
    assert_ne!(key(&[("href", "/a")]), key(&[("href", "http://a")]));
    assert_ne!(key(&[("href", "/a")]), key(&[("href", "/a.pdf")]));
    // A named id, an unnamed one, and none.
    assert_eq!(key(&[("id", "one")]), key(&[("id", "two")]));
    assert_ne!(key(&[("id", "one")]), key(&[("id", "own")]));
    assert_ne!(key(&[("id", "one")]), key(&[]));
    // Classes and state attributes by value; the chain and the tag.
    assert_ne!(key(&[("class", "a")]), key(&[("class", "b")]));
    assert_ne!(key(&[("type", "radio")]), key(&[("type", "text")]));
    assert_ne!(reads.key(1, "a", &attributes(&[])), reads.key(2, "a", &attributes(&[])));
    assert_ne!(reads.key(1, "a", &attributes(&[])), reads.key(1, "b", &attributes(&[])));
}

/// The key splits each attribute test once, when the index is built. It
/// must hold what the matcher answers from the selector's text.
#[test]
fn the_keyed_attribute_tests_answer_as_the_matcher_does() {
    let tests = [
        "data-x=a",
        "data-x=\"a\"",
        "data-x~=a",
        "data-x|=a",
        "data-x^=\"a\"",
        "data-x$='a'",
        "data-x*=a",
        "data-x*=\"\"",
        "data-x=\"a=b\"",
    ];
    let selectors: Vec<String> = tests.iter().map(|t| format!("i[{t}]")).collect();
    let (reads, _) = reads_of(&selectors.iter().map(String::as_str).collect::<Vec<_>>());
    let kept = &reads.attribute_tests["data-x"];
    assert_eq!(kept.len(), tests.len() - 1, "`=a` twice is one test");
    for value in ["a", "a b", "b a", "a-b", "ab", "ba", "b", "", "a=b", "x~=a", "A"] {
        let attributes: rustkit_dom::AttrMap =
            [("data-x".to_string(), value.to_string())].into();
        let MatchKeyValue::Tests(keyed) = reads.keyed_value("data-x", value) else {
            panic!("data-x is tested");
        };
        assert_eq!(keyed.len(), kept.len());
        for test in tests {
            let (op, operand) = SelectorMatcher::attr_selector_test(test).expect("operator");
            let at = kept.iter().position(|(o, v)| *o == op && *v == *operand).expect("kept");
            assert_eq!(
                keyed[at],
                SelectorMatcher.match_attribute_selector(test, &attributes),
                "[{test}] on data-x={value:?}"
            );
        }
    }
    // A bare `[name]` is no test: the key holds the name's presence.
    assert!(SelectorMatcher::attr_selector_test("data-x").is_none());
    // The matcher itself, operator by operator.
    for (test, value, passes) in [
        ("data-x=a", "a", true),
        ("data-x=a", "ab", false),
        ("data-x~=a", "b a", true),
        ("data-x~=a", "ba", false),
        ("data-x|=a", "a", true),
        ("data-x|=a", "a-b", true),
        ("data-x|=a", "ab", false),
        ("data-x^=a", "ab", true),
        ("data-x^=a", "ba", false),
        ("data-x$=a", "ba", true),
        ("data-x$=a", "ab", false),
        ("data-x*=a", "bab", true),
        ("data-x*=a", "b", false),
    ] {
        let attributes: rustkit_dom::AttrMap =
            [("data-x".to_string(), value.to_string())].into();
        assert_eq!(
            SelectorMatcher.match_attribute_selector(test, &attributes),
            passes,
            "[{test}] on data-x={value:?}"
        );
        assert!(!SelectorMatcher.match_attribute_selector(test, &rustkit_dom::AttrMap::new()));
    }
}

#[test]
fn matches_are_shared_only_for_the_slice_the_enclosing_scope_named() {
    let e = engine();
    let sheets = vec![rustkit_css::Stylesheet::parse("#top li { color: red } li { margin: 0 }").expect("css")];
    let _index = RuleIndexScope::install(e.lctx.build_rule_index(&sheets));
    let ix = active_rule_index(&sheets).expect("index");
    let _scope = StyleShareScope::install(StyleShareMode::Share);
    let none = rustkit_dom::AttrMap::new();
    let chain = |tag: &str, id: Option<&str>| -> Vec<Ancestor> {
        vec![Rc::new((tag.to_string(), Vec::new(), id.map(str::to_string), None))]
    };
    let (top, plain, other) = (chain("ul", Some("top")), chain("ul", None), chain("ul", Some("x")));

    // No scope: nothing is keyed.
    assert!(matches!(match_share_lookup(&ix, "li", &none, &top), MatchShared::Untracked));

    let stored = |ancestors: &[Ancestor]| {
        let _chain = MatchShareChain::enter(&sheets, &[], ancestors);
        // Another slice than the scope's, equal or not, is not keyed.
        let other_slice = ancestors.to_vec();
        assert!(matches!(
            match_share_lookup(&ix, "li", &none, &other_slice),
            MatchShared::Untracked
        ));
        match match_share_lookup(&ix, "li", &none, ancestors) {
            MatchShared::Miss(key) => {
                match_share_store(MatchShared::Miss(key), MatchShareEntry::default());
                false
            }
            MatchShared::Hit(_) => true,
            _ => panic!("a scoped slice is keyed"),
        }
    };
    assert!(!stored(&top), "first under #top");
    assert!(stored(&top), "the same chain again");
    assert!(!stored(&plain), "an id a rule names tells the chains apart");
    assert!(stored(&other), "an id no rule names does not");
    assert!(matches!(match_share_lookup(&ix, "li", &none, &top), MatchShared::Untracked));
}

#[test]
fn sharing_resumes_for_repeated_children_after_a_run_of_unique_elements() {
    let e = engine();
    let mut page = String::from("<!doctype html><style>.red span { color: red } .blue span { color: blue }</style>");
    for i in 0..2100 {
        page.push_str(&format!("<div class='v{i}' style='width:{i}px'></div>"));
    }
    // The first parent's children cross the end of the bypass window.
    for class in ["red", "blue"] {
        page.push_str(&format!("<div class='{class}'>"));
        page.push_str(&"<span>x</span>".repeat(800));
        page.push_str("</div>");
    }
    let (full, _) = paint_page(&e, &page, StyleShareMode::Off);
    let (shared, (hits, misses, _, _)) = paint_page(&e, &page, StyleShareMode::Share);
    let (match_hits, match_misses, _) = match_share_last();
    assert!(hits > 1000 && misses < 600, "styles: {hits} hits, {misses} misses");
    assert!(match_hits > 1000 && match_misses < 600, "matches: {match_hits} hits, {match_misses} misses");
    assert_eq!(shared, full);
    let (_, (_, misses, mismatches, parents)) = paint_page(&e, &page, StyleShareMode::Verify);
    assert!(misses >= 2100 && match_share_last().1 >= 2100, "verify must check the whole tree");
    assert_eq!((mismatches, parents, match_share_last().2), (0, 0, 0));
}

#[test]
fn a_sharing_build_paints_what_a_full_cascade_paints() {
    let e = engine();
    let (full, off) = paint(&e, StyleShareMode::Off);
    let (shared, (hits, misses, _, _)) = paint(&e, StyleShareMode::Share);

    assert!(!full.contains("unseen") && full.contains("anyway"), "the page's own traps");
    assert_eq!(off, (0, 0, 0, 0), "an unshared build keeps no share state");
    // Odd and even items differ (`:nth-child(2n)`), and so do the links
    // inside them. The first list's third and fourth items repeat its
    // first and second, links included (4); the other two lists' third
    // items repeat their first (2 each); the third note repeats the
    // first (1). Nothing is shared across the lists or with the inline-
    // styled note.
    assert_eq!((hits, misses), (9, 20), "shared and computed styles");
    assert_eq!(shared, full);
}

/// Look-alikes that match the same rules but differ in an attribute the UA defaults read:
/// `a[href]` (`cursor: pointer`), `audio[controls]` (shown or not), `[popover]` (fixed, next
/// to a `[hidden]` one: both `display: none`). microsoft's carousel: a skip link with no `href`
/// shared the style of the `href="#"` one before it and got `cursor: pointer` (#2944).
/// Chrome 148: docs/diagnostics/2026-12-08/style-share-ua-attributes/.
#[test]
fn an_attribute_the_ua_defaults_read_is_in_the_share_key() {
    let e = engine();
    let page = include_str!("../../../../docs/diagnostics/2026-12-08/style-share-ua-attributes/page.html");
    let (_, (_, _, mismatches, _)) = paint_page(&e, page, StyleShareMode::Verify);
    assert_eq!(mismatches, 0, "a shared style differs from the element's own");
}

#[test]
fn verify_mode_finds_no_difference_between_a_shared_and_a_fresh_style() {
    let e = engine();
    let (full, _) = paint(&e, StyleShareMode::Off);
    let (_, (shared_hits, _, _, _)) = paint(&e, StyleShareMode::Share);
    let (verified, (hits, _, mismatches, parent_mismatches)) =
        paint(&e, StyleShareMode::Verify);

    assert_eq!(hits, shared_hits, "verify checks every style a sharing build shares");
    assert_eq!(mismatches, 0);
    assert_eq!(parent_mismatches, 0);
    assert_eq!(verified, full);
}

#[test]
fn an_element_whose_parent_is_not_the_enclosing_scope_shares_nothing() {
    let _scope = StyleShareScope::install(StyleShareMode::Share);
    let named = ComputedStyle::new();
    let other = ComputedStyle::new();
    let key = || StyleShareKey {
        source: (0, 0, 0),
        parent: 0,
        tag: "p".to_string(),
        rules: Vec::new(),
        inline: None,
        hints: Vec::new(),
        ua_hidden: false,
    };

    // No scope at all, then a scope naming another style, then a scope
    // whose own style has no share id.
    assert!(matches!(style_share_lookup(&other, key), StyleShared::Untracked));
    let parent = StyleShareParent::enter(&named, Some(7));
    assert!(matches!(style_share_lookup(&other, key), StyleShared::Untracked));
    let unnamed = StyleShareParent::enter(&other, None);
    assert!(matches!(style_share_lookup(&other, key), StyleShared::Untracked));
    drop(unnamed);

    // Under the named parent: a miss, then a hit once stored.
    let miss = style_share_lookup(&named, key);
    assert!(matches!(miss, StyleShared::Miss(_)));
    style_share_store(miss, &ComputedStyle::new());
    assert!(matches!(style_share_lookup(&named, key), StyleShared::Hit(_)));

    // The scope ends: the same style is no longer a known parent.
    drop(parent);
    assert!(matches!(style_share_lookup(&named, key), StyleShared::Untracked));
}

#[test]
fn every_untracked_or_computed_style_gets_an_id_of_its_own() {
    let _scope = StyleShareScope::install(StyleShareMode::Share);
    let named = ComputedStyle::new();
    let key = |tag: &'static str| {
        move || StyleShareKey {
            source: (0, 0, 0),
            parent: 0,
            tag: tag.to_string(),
            rules: Vec::new(),
            inline: None,
            hints: Vec::new(),
            ua_hidden: false,
        }
    };
    let (_, untracked) = style_share_tracked(|| style_share_lookup(&named, key("p")));
    let _parent = StyleShareParent::enter(&named, untracked);
    let id_of = |tag: &'static str| {
        style_share_tracked(|| {
            let found = style_share_lookup(&named, key(tag));
            style_share_store(found, &ComputedStyle::new());
        })
        .1
    };
    let (p, div, p_again) = (id_of("p"), id_of("div"), id_of("p"));

    assert!(untracked.is_some());
    assert!(p.is_some() && p != untracked && p != div);
    assert_eq!(p_again, p, "a shared style keeps the id it was stored under");
    assert_eq!(style_share_tracked(|| ()).1, None, "no cascade, no id");
}
