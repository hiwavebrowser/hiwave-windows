use super::*;


fn attrs(pairs: &[(&str, &str)]) -> rustkit_dom::AttrMap {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn ancestor(tag: &str, classes: &[&str], id: Option<&str>) -> Ancestor {
    Rc::new((
        tag.to_string(),
        classes.iter().map(|c| c.to_string()).collect(),
        id.map(str::to_string),
        None,
    ))
}

#[test]
fn a_selector_is_parsed_once_not_once_per_element() {
    // After the rule index, github's cascade was still 11 s: every
    // candidate re-validated and re-tokenized its selector string for
    // every element, and re-parsed each compound for every ancestor.
    let ancestors: Vec<_> = (0..30).map(|_| ancestor("div", &["x"], None)).collect();
    let selector = "main.page section .card > .title";
    SELECTOR_TOKENIZATIONS.with(|n| n.set(0));
    for _ in 0..200 {
        assert!(!SelectorMatcher.selector_matches(
            selector,
            "h2",
            &attrs(&[("class", "title")]),
            &ancestors,
            &[],
            SiblingContext::SOLE,
        ));
    }
    let tokenized = SELECTOR_TOKENIZATIONS.with(|n| n.get());
    assert!(
        tokenized <= 1,
        "200 elements asked about one selector; it was tokenized {tokenized} times"
    );
}

#[test]
fn the_ancestor_filter_rejects_only_what_the_walk_rejects() {
    // Nearest ancestor first, as the cascade passes them.
    let chain = vec![
        ancestor("div", &["card", "wide"], None),
        ancestor("section", &["sec"], Some("s1")),
        ancestor("main", &["page"], Some("app")),
    ];
    let t = attrs(&[("class", "t")]);
    let selectors = [
        "main .t",
        "MAIN .t",
        "main#app.page .t",
        "#app .t",
        ".card > .t",
        ".sec > .t",
        "section.sec .card.wide > .t",
        "*.card .t",
        ".card:hover .t",
        ":is(.card, .nope) .t",
        ":is(.nope) .t",
        "div[data-x] .t",
        ".card + .t",
        ".missing .t",
        "#nope .t",
        "article .t",
        "main .missing .t",
        ".t",
        "main .t, .missing .t",
    ];
    let run = |s: &str, chain: &[Ancestor]| {
        SelectorMatcher.selector_matches(s, "p", &t, chain, &[], SiblingContext::SOLE)
    };
    for chain in [&chain[..], &chain[1..], &[]] {
        let expected: Vec<bool> = selectors.iter().map(|s| run(s, chain)).collect();
        ANCESTOR_FILTER_REJECTS.with(|n| n.set(0));
        let filtered: Vec<bool> = {
            let _scope = AncestorFilterScope::install(chain);
            selectors.iter().map(|s| run(s, chain)).collect()
        };
        assert_eq!(filtered, expected, "chain of {}", chain.len());
        assert!(ANCESTOR_FILTER_REJECTS.with(|n| n.get()) > 0, "chain of {}", chain.len());
    }
    {
        let _scope = AncestorFilterScope::install(&chain);
        assert!(run("MAIN .t", &chain) && run("section.sec .card.wide > .t", &chain));
        assert!(!run(".missing .t", &chain) && !run("#nope .t", &chain));
    }
    // A filter never answers for another slice, even one of equal length.
    let other = vec![ancestor("x", &[], None); 3];
    let _scope = AncestorFilterScope::install(&chain);
    assert!(ancestor_filter_admits(&other, &[ancestor_key_hash(b'.', "missing")]));
    assert!(!ancestor_filter_admits(&chain, &[ancestor_key_hash(b'.', "missing")]));
    assert!(ancestor_filter_admits(&chain, &[ancestor_key_hash(b'<', "SECTION")]));
}

#[test]
fn simple_selectors_leave_the_ancestor_filter_unbuilt() {
    let chain = [ancestor("main", &["page"], None)];
    let _scope = AncestorFilterScope::install(&chain);
    let initialized = || ANCESTOR_FILTER.with(|c| c.borrow().as_ref().unwrap().filter.get().is_some());
    let attributes = attrs(&[("class", "title")]);
    let matches = |s| SelectorMatcher.selector_matches(s, "p", &attributes, &chain, &[], SiblingContext::SOLE);
    assert!(matches("p.title"));
    assert!(!matches(".other"));
    assert!(!initialized());
    assert!(matches(".page .title"));
    assert!(initialized());
    {
        let _nested = AncestorFilterScope::install(&[]);
        assert!(!initialized());
        assert!(!ancestor_filter_admits(&[], &[ancestor_key_hash(b'.', "page")]));
    }
    assert!(initialized());
    assert!(matches(".page .title"));
}

// The filter answers for a suffix of the chain it was built from (its
// key set is a subset), which is the chain a complex `:is()` member is
// matched against. Not for a prefix, nor for a disjoint slice.
#[test]
fn the_ancestor_filter_answers_for_a_suffix_of_its_chain() {
    let chain = vec![
        ancestor("div", &["card", "wide"], None),
        ancestor("section", &["sec"], Some("s1")),
        ancestor("main", &["page"], Some("app")),
    ];
    let missing = [ancestor_key_hash(b'.', "missing")];
    let card = [ancestor_key_hash(b'.', "card")];
    let _scope = AncestorFilterScope::install(&chain);
    // An early suffix query cannot seed the full filter without .card.
    assert!(ancestor_filter_admits(&chain[1..], &missing));
    assert!(ancestor_filter_admits(&chain, &card));
    assert!(!ancestor_filter_admits(&chain[1..], &missing));
    assert!(!ancestor_filter_admits(&chain[2..], &missing));
    assert!(!ancestor_filter_admits(&chain[3..], &missing));
    // Still a filter: a key the chain has is admitted for its suffixes
    // too, and the walk decides.
    assert!(ancestor_filter_admits(&chain[1..], &card));
    // A prefix is not a suffix; a disjoint slice is not this chain.
    assert!(ancestor_filter_admits(&chain[..2], &missing));
    let other = vec![ancestor("x", &[], None); 3];
    assert!(ancestor_filter_admits(&other, &missing));
    assert!(ancestor_filter_admits(&other[1..], &missing));
}

// `:is(.nope *) .t` with no `.nope` ancestor: the member `.nope *` is
// matched with each ancestor as subject against the rest of the chain,
// and the filter rejects it there instead of the walk running it.
#[test]
fn a_complex_is_member_that_cannot_match_is_rejected_by_the_filter() {
    let chain = vec![
        ancestor("div", &["card", "wide"], None),
        ancestor("section", &["sec"], Some("s1")),
        ancestor("main", &["page"], Some("app")),
    ];
    let t = attrs(&[("class", "t")]);
    let selectors = [":is(.nope *) .t", ":is(.page *) .t", ":is(.sec > *) .t", ":is(.card *) .t"];
    let run = |s: &str| SelectorMatcher.selector_matches(s, "p", &t, &chain, &[], SiblingContext::SOLE);
    let expected: Vec<bool> = selectors.iter().map(|s| run(s)).collect();
    assert_eq!(expected, vec![false, true, true, false]);
    ANCESTOR_FILTER_REJECTS.with(|n| n.set(0));
    let filtered: Vec<bool> = {
        let _scope = AncestorFilterScope::install(&chain);
        selectors.iter().map(|s| run(s)).collect()
    };
    assert_eq!(filtered, expected);
    // The rules themselves have no ancestor keys (an `:is()` leaves
    // none); only a member is rejected, and only `.nope *`, at each of
    // the three ancestors. `.card *` is admitted everywhere: the filter
    // is the whole chain's, and the walk finds no card above the card.
    assert_eq!(ANCESTOR_FILTER_REJECTS.with(|n| n.get()), 3);
}

// What a complex `:is()` member reads of the ancestor it takes as its
// subject (`AncestorCompound::complex_alternatives_hold`): the key tuple
// decides tag, classes, id and the member's own combinators; what the
// tuple does not carry reads as absent, not as permissive.
#[test]
fn a_complex_is_member_reads_its_subject_from_the_key_tuple() {
    let chain = vec![
        ancestor("div", &["card", "wide"], None),
        ancestor("section", &["sec"], Some("s1")),
        ancestor("main", &["page"], Some("app")),
    ];
    let t = attrs(&[("class", "t")]);
    let run = |s: &str| SelectorMatcher.selector_matches(s, "p", &t, &chain, &[], SiblingContext::SOLE);
    // Decided from the tuple and the chain.
    assert!(run(":is(.sec div.card) .t"));
    assert!(run(":is(#app > .sec > .card) .t"));
    assert!(run(":is(main#app .card.wide) .t"));
    assert!(!run(":is(.sec .nope) .t"));
    assert!(!run(":is(.sec > .page) .t"));
    assert!(!run(":is(.sec .card:hover) .t"));
    // False where the tuple carries nothing: attributes beyond class
    // and id, earlier siblings, a position past the first.
    assert!(!run(":is(.sec [data-x]) .t"));
    assert!(!run(":is(.sec .x + .card) .t"));
    assert!(!run(":is(.sec .x ~ .card) .t"));
    assert!(!run(":is(.sec .card:nth-child(2)) .t"));
    assert!(!run(":is(.sec .card:nth-last-child(2)) .t"));
    // True: the stand-in is a sole child whose attributes are its
    // class and id.
    assert!(run(":is(.sec [class~=card]) .t"));
    assert!(run(":is(.sec :not([data-x])) .t"));
    assert!(run(":is(.sec .card:first-child) .t"));
    assert!(run(":is(.sec .card:last-child) .t"));
    assert!(run(":is(.sec .card:only-child) .t"));
    assert!(run(":is(.sec .card:nth-child(1)) .t"));
}

#[test]
fn a_selector_list_holds_its_members_prepared() {
    // github's comma lists: each member used to be matched by string,
    // i.e. hashed back into the prepared cache per candidate element.
    let m = SelectorMatcher;
    let list = m.prepared_selector(".a .x,  main .t , .nope");
    let PreparedSelector::List(members) = &*list else {
        panic!("a comma list prepares as a List");
    };
    assert_eq!(members.len(), 3);
    assert!(members.iter().all(|m| matches!(**m, PreparedSelector::Complex { .. })));
    assert!(
        Rc::ptr_eq(&members[1], &m.prepared_selector("main .t")),
        "members are trimmed and shared with the cache"
    );
    let main = vec![ancestor("main", &[], None)];
    let t = attrs(&[("class", "t")]);
    assert!(m.selector_matches_prepared(&list, "div", &t, &main, &[], SiblingContext::SOLE));
    assert!(!m.selector_matches_prepared(&list, "div", &t, &[], &[], SiblingContext::SOLE));
}

#[test]
fn a_sibling_compound_checks_the_siblings_form_state() {
    // wikipedia's dropdowns: `.dd .checkbox:checked ~ .content { display:
    // block }`. The sibling compound was matched by tag/class/id only,
    // so `:checked` was ignored and every closed menu painted open.
    let sibling = |attributes: &[(&str, &str)]| -> Vec<SiblingKey> {
        let a = attrs(attributes);
        vec![("input".to_string(), vec!["cb".to_string()], None, ElementState::of("input", &a))]
    };
    let unchecked = sibling(&[("type", "checkbox"), ("class", "cb")]);
    let checked = sibling(&[("type", "checkbox"), ("class", "cb"), ("checked", "")]);
    let disabled = sibling(&[("type", "checkbox"), ("class", "cb"), ("disabled", "")]);
    let cases: &[(&str, &Vec<SiblingKey>, bool)] = &[
        (".cb:checked ~ .content", &unchecked, false),
        (".cb:checked ~ .content", &checked, true),
        ("input.cb:checked + .content", &unchecked, false),
        ("input.cb:checked + .content", &checked, true),
        (".cb:checked:disabled ~ .content", &checked, false),
        (".cb:disabled ~ .content", &disabled, true),
        (".cb:enabled ~ .content", &disabled, false),
        (".cb:enabled ~ .content", &unchecked, true),
        // Not decidable from the state flags: still permissive.
        (".cb:first-child ~ .content", &unchecked, true),
    ];
    for (selector, siblings, want) in cases {
        let got = SelectorMatcher.selector_matches(
            selector,
            "div",
            &attrs(&[("class", "content")]),
            &[],
            siblings,
            SiblingContext::SOLE,
        );
        assert_eq!(got, *want, "{selector} with {:?}", siblings[0].3);
    }
}

#[test]
fn an_undefined_custom_element_name_is_not_defined() {
    // The registry rule since #677: an element with a valid custom
    // element name that no script defined is `:not(:defined)`, as in
    // Chrome. This pinned the rule before it (every element `:defined`,
    // so microsoft's `:not(:defined) { visibility: hidden }` guard never
    // hid its header) and has failed on macOS since #677 landed. The
    // header is shown now by the settle after a load that lost a script
    // (`shadow_tree_tests`); nothing is settled here.
    let cases: &[(&str, &str, bool)] = &[
        (":defined", "div", true),
        (":not(:defined)", "div", false),
        (":defined", "ms-header", false),
        (":not(:defined)", "ms-header", true),
        ("ms-header:not(:defined)", "ms-header", true),
    ];
    for (selector, tag, want) in cases {
        let got = SelectorMatcher.selector_matches(selector, tag, &attrs(&[]), &[], &[], SiblingContext::SOLE);
        assert_eq!(got, *want, "{selector} on <{tag}>");
    }
}

#[test]
fn prepared_selectors_match_like_the_string_matcher_did() {
    let chain = vec![
        ancestor("section", &["card", "wide"], Some("main")),
        ancestor("body", &[], None),
        ancestor("html", &[], None),
    ];
    let prev: Vec<SiblingKey> = [ancestor("p", &["lead"], None), ancestor("hr", &[], Some("rule"))]
        .into_iter()
        .map(|a| {
            let (t, c, id, _) = (*a).clone();
            (t, c, id, ElementState::default())
        })
        .collect();
    let cases: &[(&str, bool)] = &[
        ("section .t", true),
        ("SECTION.card.wide#main > .t", true),
        ("section.card.narrow .t", false),
        ("#main .t", true),
        ("#other .t", false),
        ("html body > section > .t", true),
        ("html > section .t", false),
        ("* .t", true),
        ("section:hover .t", false),
        ("section:first-child .t", true),
        ("section[data-x] .t", true),
        ("p.lead ~ .t", true),
        ("hr#rule + .t", true),
        ("p + .t", false),
        (".café .t", false),
        ("section .t, .nope", true),
        (".nope, .t::before", false),
        (".t:frobnicate, section .t", false),
        ("section >", false),
    ];
    for (selector, want) in cases {
        for _ in 0..2 {
            // Second pass is served from the cache.
            assert_eq!(
                SelectorMatcher.selector_matches(
                    selector,
                    "div",
                    &attrs(&[("class", "t")]),
                    &chain,
                    &prev,
                    SiblingContext::SOLE,
                ),
                *want,
                "{selector}"
            );
        }
    }
    let accented = vec![ancestor("div", &["café"], None)];
    assert!(SelectorMatcher.selector_matches(
        ".café .t",
        "div",
        &attrs(&[("class", "t")]),
        &accented,
        &[],
        SiblingContext::SOLE,
    ));
}

/// The compiled subject compound must agree with the string matcher it
/// replaced on every (selector, element) pair, quirks included.
#[test]
fn compiled_subject_matches_like_the_string_matcher() {
    let escaped_class = rustkit_css::encode_selector_escapes(".sm\\:flex").into_owned();
    let escaped_id = rustkit_css::encode_selector_escapes("#a\\.b").into_owned();
    let mut selectors: Vec<&str> = vec![
        "*",
        ":root",
        "#main",
        "#main.card",
        "#MAIN",
        ".card",
        ".card.wide",
        ".card.narrow",
        ".",
        "..card",
        "div",
        "DIV",
        "span",
        "div.card",
        "div.card.wide#main",
        "div#main",
        "div#other",
        "div[data-x]",
        "div[data-x=\"1\"]",
        "[data-x]",
        "[data-x=2]",
        "div[unclosed",
        ".card[data-x]",
        "div:first-child",
        "div:last-child",
        "div:empty",
        "div:hover",
        ":not(.card)",
        ":not(.nope)",
        ".card:not(.wide)",
        ":is(div, span).card",
        ":where(p)",
        "div:nth-child(1)",
        "div:nth-child(2n+1 of .card)",
        ":not(:is(.a, .b))",
        // Selector-list arguments, compiled once into `SubjectPart::List`.
        ":not()",
        ":is()",
        ":not(.card, #main)",
        ":not( .nope ,  .t )",
        ":is(div > .card, .card)",
        ":is(div .card)",
        ":not(div .card)",
        ":where(:not(.card), html)",
        "div:is(:first-child):not(:empty)",
        ":-webkit-any(span, p)",
        ":matches(DIV.card)",
        ":is(div[data-x=\"a,b\"], p)",
        ":has(.card)",
        ":",
        "div:",
        "*.card",
        "div$weird",
        "div.card$weird.nope",
        ".t",
    ];
    selectors.push(&escaped_class);
    selectors.push(&escaped_id);
    let elements: Vec<(&str, rustkit_dom::AttrMap)> = vec![
        ("div", attrs(&[("class", "card wide"), ("id", "main"), ("data-x", "1")])),
        ("DIV", attrs(&[("class", "card")])),
        ("div", attrs(&[])),
        ("html", attrs(&[])),
        ("span", attrs(&[("class", "t"), ("id", "other")])),
        ("div", attrs(&[("class", "sm:flex t"), ("id", "a.b")])),
        ("p", attrs(&[("class", ""), ("data-x", "2")])),
    ];
    let sibs = [SiblingContext::SOLE, SiblingContext::SOLE.with_children(true)];
    for selector in &selectors {
        let subject = SubjectCompound::parse(&SelectorMatcher, selector);
        for (tag, attributes) in &elements {
            for sib in sibs {
                assert_eq!(
                    subject.matches(&SelectorMatcher, tag, attributes, &[], &[], sib),
                    SelectorMatcher.simple_selector_matches_with_pseudo(selector, tag, attributes, sib),
                    "{selector:?} on {tag} {attributes:?}"
                );
            }
        }
    }
}

#[test]
fn cascade_skips_the_full_matcher_for_rules_whose_subject_cannot_match() {
    // A real-site stylesheet is thousands of class rules; any one element
    // matches a handful. Running the string matcher on every pair was
    // 33-41s per style pass on Wikipedia (real-site board, LOADS 30s).
    let mut css = String::new();
    for i in 0..500 {
        css.push_str(&format!(".miss-{i} {{ color: red }}\n"));
    }
    css.push_str(".hit { color: blue }\n");
    let sheet = Stylesheet::parse(&css).expect("css");
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();

    FULL_SELECTOR_MATCHES.with(|n| n.set(0));
    let style = engine.lctx.compute_style_for_element(
        "div",
        &attrs(&[("class", "hit")]),
        std::slice::from_ref(&sheet),
        &vars,
        &[],
        &[],
        SiblingContext::SOLE,
        None,
    );
    let full = FULL_SELECTOR_MATCHES.with(|n| n.get());

    assert_eq!(style.color, rustkit_css::Color::new(0, 0, 255, 1.0));
    assert!(
        full <= 1,
        "the 500 .miss-N rules must be rejected before the full matcher; \
         it ran {full} times"
    );
}

#[test]
fn an_indexed_cascade_never_visits_rules_filed_under_other_subjects() {
    // facebook ships 30,705 rules; even the cheap prefilter on every
    // rule, for every element, was 6 s of each relayout (and ::before /
    // ::after walked the whole list twice more). With the build's index
    // installed an element visits only the rules filed under its own
    // id, classes and tag, plus the universal ones.
    let mut css = String::new();
    for i in 0..500 {
        css.push_str(&format!(".miss-{i} {{ color: red }}\n"));
        css.push_str(&format!("#miss-{i} {{ color: red }}\n"));
        css.push_str(&format!("x-miss-{i} {{ color: red }}\n"));
    }
    css.push_str(".hit { color: blue }\n");
    let sheet = Stylesheet::parse(&css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();

    let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(sheets));
    CANDIDATE_VISITS.with(|n| n.set(0));
    let style = engine.lctx.compute_style_for_element(
        "div",
        &attrs(&[("class", "hit"), ("id", "main")]),
        sheets,
        &vars,
        &[],
        &[],
        SiblingContext::SOLE,
        None,
    );
    let visits = CANDIDATE_VISITS.with(|n| n.get());

    assert_eq!(style.color, rustkit_css::Color::new(0, 0, 255, 1.0));
    assert!(
        visits <= 1,
        "1,500 rules filed under other subjects must not be visited; \
         {visits} candidates were"
    );
}

#[test]
fn pseudo_elements_only_run_the_matcher_on_rules_that_can_apply() {
    // create_pseudo_element walked every rule and ran the FULL matcher on
    // each `…::before` base selector, allocating twice per rule.
    let mut css = String::new();
    for i in 0..500 {
        css.push_str(&format!(".miss-{i}::before {{ content: \"x\" }}\n"));
        css.push_str(&format!(".miss-{i} {{ color: red }}\n"));
    }
    css.push_str(".hit::before { content: \"ok\" }\n");
    let sheet = Stylesheet::parse(&css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();

    let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(sheets));
    FULL_SELECTOR_MATCHES.with(|n| n.set(0));
    let before = engine.create_pseudo_element(
        "div",
        &attrs(&[("class", "hit")]),
        sheets,
        &vars,
        &[],
        &[],
        SiblingContext::SOLE,
        "::before",
    );
    let full = FULL_SELECTOR_MATCHES.with(|n| n.get());

    assert!(before.is_some(), ".hit::before must still generate its box");
    assert!(
        full <= 1,
        "the 500 .miss-N::before rules must be rejected before the full \
         matcher; it ran {full} times"
    );
}

#[test]
fn indexed_pseudo_styles_match_the_string_path() {
    // The indexed path matches each pseudo rule by the index's prepared
    // base selector and stored specificity; it must pick the same rules,
    // in the same order, as matching the base selector string.
    let css = "::before { content: \"bare\"; color: red }\n\
               .a::before { content: \"a\" }\n\
               div.a:before { color: blue }\n\
               #i.a::before { content: \"id\" !important }\n\
               .a::before { content: \"late\" }\n\
               ul > li.b::after { content: \"child\" }\n\
               nav li.b::after { content: \"desc\"; color: green }\n\
               li.b + li.b::after { content: \"adj\" }\n\
               li:first-child::after { content: \"first\" }\n\
               :is(.a, .b)::after { color: purple }\n\
               .a:frobnicate::before { content: \"never\" }\n\
               [data-x]::after { content: attr(data-x) }\n\
               .a , .b::after { content: \"list\" }\n";
    let sheet = Stylesheet::parse(css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let li = |c: &str| Rc::new(("li".to_string(), vec![c.to_string()], None::<String>, None));
    let ancestors_sets: [Vec<Ancestor>; 3] = [
        vec![],
        vec![Rc::new(("ul".to_string(), vec![], None, None)), Rc::new(("nav".to_string(), vec![], None, None))],
        vec![li("b"), Rc::new(("ol".to_string(), vec![], None, None))],
    ];
    let elements = [
        ("div", attrs(&[("class", "a")])),
        ("div", attrs(&[("class", "a"), ("id", "i")])),
        ("li", attrs(&[("class", "b")])),
        ("li", attrs(&[("class", "b"), ("data-x", "v")])),
        ("span", attrs(&[])),
    ];
    let sibling_sets: [(Vec<SiblingKey>, SiblingContext); 2] = [
        (vec![], SiblingContext::SOLE),
        (
            vec![("li".to_string(), vec!["b".to_string()], None, ElementState::default())],
            SiblingContext { index: 1, count: 2, type_index: 1, type_count: 2, has_children: false },
        ),
    ];
    let styles = |indexed: bool| {
        let _scope = indexed.then(|| RuleIndexScope::install(engine.lctx.build_rule_index(sheets)));
        let mut out = Vec::new();
        for (tag, a) in &elements {
            for ancestors in &ancestors_sets {
                for (siblings, sib) in &sibling_sets {
                    for pseudo in ["::before", "::after"] {
                        out.push(format!(
                            "{tag} {a:?} {ancestors:?} {pseudo}: {:?}",
                            engine.lctx.pseudo_element_style(
                                tag, a, sheets, ancestors, siblings, *sib, pseudo, None,
                            )
                        ));
                    }
                }
            }
        }
        out
    };
    let (plain, indexed) = (styles(false), styles(true));
    assert!(plain.iter().any(|s| s.contains("Some(")), "the fixture must generate boxes");
    for (p, i) in plain.iter().zip(&indexed) {
        assert_eq!(p, i);
    }
}

#[test]
fn rule_index_specificity_matches_selector_specificity() {
    // The cascade sorts matched rules by the index's stored specificity;
    // it must be exactly what `selector_specificity` computes.
    let css = "div {} .a {} #b {} div.a > p:first-child {} a:not(.x) {} \
               :where(#y) span {} ul li + li {} [data-z] {} .c::before {} \
               h1, #d .e {} * {}";
    let sheet = Stylesheet::parse(css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let ix = engine.lctx.build_rule_index(sheets);
    assert_eq!(ix.specificity.len(), sheet.rules.len());
    for (g, rule) in sheet.rules.iter().enumerate() {
        assert_eq!(
            ix.specificity[g],
            SelectorMatcher.selector_specificity(&rule.selector),
            "{}",
            rule.selector
        );
    }
}

/// Selectors 4 §17: a list's specificity is its most specific MATCHING
/// member's. linkedin's reset `a,a:focus,a:hover{color:#0a66c2}` scored
/// (0,1,1) on every link, so it beat `.text-color-text-secondary` (0,1,0)
/// and the nav labels came out blue instead of gray. Checked with and
/// without the rule index installed (the two cascade paths).
#[test]
fn a_selector_list_cascades_with_its_matching_members_specificity() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let sheet = Stylesheet::parse(
        "a, a:focus, a:hover { color: blue; } .sec { color: green; } \
         i, i.zz#qq { color: blue; } .one { color: green; } \
         em, #hit { color: green; } .two { color: blue; } \
         u { color: red; } u, u.x { color: green; }",
    )
    .expect("sheet");
    let vars = HashMap::new();
    let style = |tag: &str, pairs: &[(&str, &str)]| {
        engine.lctx.compute_style_for_element(
            tag,
            &attrs(pairs),
            std::slice::from_ref(&sheet),
            &vars,
            &[],
            &[],
            SiblingContext::SOLE,
            None,
        )
    };
    let green = rustkit_css::Color::new(0, 128, 0, 1.0);
    let check = |path: &str| {
        assert_eq!(style("a", &[("class", "sec")]).color, green, "{path}: `a` is (0,0,1)");
        assert_eq!(style("i", &[("class", "one")]).color, green, "{path}: unmatched `i.zz#qq`");
        // The matching member is the more specific one: (1,0,0) wins.
        assert_eq!(style("em", &[("id", "hit"), ("class", "two")]).color, green, "{path}: `#hit`");
        // Equal specificity: the later rule still wins by source order.
        assert_eq!(style("u", &[]).color, green, "{path}: source order");
    };
    check("string path");
    let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(std::slice::from_ref(&sheet)));
    check("indexed path");
}

#[test]
fn list_member_specificity_splits_at_top_level_only() {
    let specs = SelectorMatcher.list_member_specificity(":is(a, b) c, #d, .e");
    let order: Vec<usize> = specs.iter().map(|&(i, _)| i).collect();
    assert_eq!(order[0], 1, "#d is the most specific member: {specs:?}");
    assert_eq!(specs.len(), 3, "`:is(a, b)` is one member: {specs:?}");
    assert!(SelectorMatcher.list_member_specificity(":is(a, b) c").is_empty());
    assert!(SelectorMatcher.list_member_specificity(".a").is_empty());
}

#[test]
fn rule_index_prepared_selectors_match_like_the_string_path() {
    // The indexed cascade matches through the index's stored prepared
    // selector; it must agree with `selector_matches` on the string.
    let css = "div {} .a {} #b {} div.a > p:first-child {} a:not(.x) {} \
               :where(#y) span {} ul li + li {} [data-z] {} .c::before {} \
               h1, #d .e {} * {} section .a {} .a.b {}";
    let sheet = Stylesheet::parse(css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let ix = engine.lctx.build_rule_index(sheets);
    assert_eq!(ix.prepared.len(), sheet.rules.len());
    let chain = vec![
        ancestor("section", &["a"], Some("d")),
        ancestor("body", &[], None),
        ancestor("html", &[], None),
    ];
    let elements = [
        ("div", attrs(&[("class", "a b")])),
        ("span", attrs(&[("class", "e"), ("data-z", "1")])),
        ("a", attrs(&[("class", "x")])),
        ("h1", attrs(&[("id", "b")])),
        ("p", attrs(&[])),
    ];
    for (g, rule) in sheet.rules.iter().enumerate() {
        for (tag, attributes) in &elements {
            assert_eq!(
                SelectorMatcher.selector_matches_prepared(
                    &ix.prepared[g],
                    tag,
                    attributes,
                    &chain,
                    &[],
                    SiblingContext::SOLE,
                ),
                SelectorMatcher.selector_matches(
                    &rule.selector,
                    tag,
                    attributes,
                    &chain,
                    &[],
                    SiblingContext::SOLE,
                ),
                "{} on {tag}",
                rule.selector
            );
        }
    }
}

#[test]
fn pseudo_rules_filed_under_other_subjects_are_never_visited() {
    // github: ~1,000 `::before`/`::after` rules, every one prefiltered
    // (selector hashed, suffix trimmed) for every element, twice: half
    // of all cascade time. The pseudo lists are bucketed like the main
    // index, by their base selector's keys.
    let mut css = String::new();
    for i in 0..300 {
        css.push_str(&format!(".miss-{i}::before {{ content: \"x\" }}\n"));
        css.push_str(&format!("#miss-{i}::after {{ content: \"x\" }}\n"));
        css.push_str(&format!("[data-miss-{i}]::before {{ content: \"x\" }}\n"));
        css.push_str(&format!("x-miss-{i}:after {{ content: \"x\" }}\n"));
    }
    css.push_str(".hit::before { content: \"ok\" }\n");
    let sheet = Stylesheet::parse(&css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();

    let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(sheets));
    CANDIDATE_VISITS.with(|n| n.set(0));
    let host = attrs(&[("class", "hit"), ("id", "main")]);
    let before = engine.create_pseudo_element(
        "div", &host, sheets, &vars, &[], &[], SiblingContext::SOLE, "::before",
    );
    let after = engine.create_pseudo_element(
        "div", &host, sheets, &vars, &[], &[], SiblingContext::SOLE, "::after",
    );
    let visits = CANDIDATE_VISITS.with(|n| n.get());

    assert!(before.is_some(), ".hit::before must still generate its box");
    assert!(after.is_none());
    assert!(
        visits <= 1,
        "1,200 pseudo rules filed under other subjects must not be \
         visited; {visits} candidates were"
    );
}

#[test]
fn indexing_pseudo_rules_never_changes_which_pseudo_element_wins() {
    // Every base-selector shape: bare, tag, class, id, attribute,
    // :is/:where, :root, descendant/child, a list, single and double
    // colon, and specificity/order ties the sort must break identically.
    let css = r#"
        ::before { content: "a"; color: rgb(1, 0, 0) }
        div::before { content: "b"; color: rgb(2, 0, 0) }
        .card::before { color: rgb(3, 0, 0) }
        .card.wide:before { color: rgb(4, 0, 0) }
        #main::after { content: "c"; color: rgb(5, 0, 0) }
        [data-x]::after { content: "d"; color: rgb(6, 0, 0) }
        :is(.card, span)::before { color: rgb(7, 0, 0) }
        :where(.other)::after { color: rgb(8, 0, 0) }
        section .card::after { content: "e"; color: rgb(9, 0, 0) }
        section > p::before { color: rgb(10, 0, 0) }
        span::before, .card::before { color: rgb(11, 0, 0) }
        :root::before { color: rgb(12, 0, 0) }
        DIV.card::after { color: rgb(13, 0, 0) }
        .card::before { color: rgb(14, 0, 0) }
    "#;
    let sheet = Stylesheet::parse(css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();
    let section: Vec<Ancestor> = vec![Rc::new(("section".to_string(), vec![], None, None))];
    let hosts: Vec<(&str, rustkit_dom::AttrMap, &[Ancestor])> = vec![
        ("div", attrs(&[("class", "card wide"), ("id", "main")]), &section),
        ("div", attrs(&[("class", "card")]), &[]),
        ("p", attrs(&[("data-x", "1")]), &section),
        ("span", attrs(&[]), &[]),
        ("html", attrs(&[]), &[]),
        ("em", attrs(&[("class", "other")]), &[]),
    ];
    let pseudo = |host: &(&str, rustkit_dom::AttrMap, &[Ancestor]),
                  which: &str| {
        engine
            .create_pseudo_element(
                host.0, &host.1, sheets, &vars, host.2, &[], SiblingContext::SOLE, which,
            )
            .map(|b| b.style.color)
    };
    let plain: Vec<_> = hosts
        .iter()
        .flat_map(|h| [pseudo(h, "::before"), pseudo(h, "::after")])
        .collect();
    let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(sheets));
    let indexed: Vec<_> = hosts
        .iter()
        .flat_map(|h| [pseudo(h, "::before"), pseudo(h, "::after")])
        .collect();

    assert_eq!(indexed, plain);
    // Not vacuous: class, compound-class, id and attribute winners. The
    // bare `::before` gives every host a `content` (it matched nothing
    // while an empty base was handed to the matcher: 4 boxes, not 8).
    assert_eq!(plain.iter().filter(|c| c.is_some()).count(), 8, "{plain:?}");
    assert_eq!(plain[10], Some(rustkit_css::Color::from_rgb(1, 0, 0)), "bare ::before alone");
}

#[test]
fn a_pseudo_element_needs_a_matched_content_declaration() {
    // Matched rules without `content` (the `*::before` box-sizing reset)
    // generate nothing; `content` from any matched rule, at any
    // specificity, generates the box; `content: none` still cancels it.
    let css = r#"
        *::before, *::after { box-sizing: border-box; color: rgb(1, 0, 0) }
        .a::before { content: "x" }
        .a.b::before { color: rgb(2, 0, 0) }
        .n::after { content: "y" }
        .n.none::after { content: none }
        .q::after { content: 'z' }
    "#;
    let sheet = Stylesheet::parse(css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();
    for indexed in [false, true] {
        let _scope = indexed.then(|| RuleIndexScope::install(engine.lctx.build_rule_index(sheets)));
        let pseudo = |class: &str, which: &str| {
            engine
                .create_pseudo_element(
                    "div", &attrs(&[("class", class)]), sheets, &vars, &[], &[],
                    SiblingContext::SOLE, which,
                )
                .map(|b| b.style.color)
        };
        assert_eq!(pseudo("plain", "::before"), None, "indexed={indexed}");
        assert_eq!(pseudo("plain", "::after"), None, "indexed={indexed}");
        let ab = pseudo("a b", "::before").expect("content from .a");
        assert_eq!((ab.r, ab.g, ab.b), (2, 0, 0), "indexed={indexed}");
        assert!(pseudo("n", "::after").is_some(), "indexed={indexed}");
        assert_eq!(pseudo("n none", "::after"), None, "indexed={indexed}");
        assert!(pseudo("q", "::after").is_some(), "indexed={indexed}");
    }
}

#[test]
fn the_index_changes_which_rules_are_visited_never_which_ones_win() {
    // Every shape the prefilter keys on, plus ones it cannot key
    // (attribute-only, pseudo-class-only, lists mixing both), and
    // specificity/order ties the sort must break identically.
    let css = r#"
        * { margin-left: 1px }
        div { color: red; margin-left: 2px }
        DIV.card { color: green }
        .card { padding-left: 3px }
        .card.wide { padding-left: 4px }
        #main { padding-right: 5px }
        div#main.card { margin-right: 6px }
        [data-x] { margin-top: 7px }
        :not(.other) { margin-bottom: 8px }
        span, .card { padding-top: 9px }
        section .card { padding-bottom: 10px }
        .card:first-child { border-left-width: 11px }
        .card { color: blue }
        p::before { content: "no" }
    "#;
    let sheet = Stylesheet::parse(css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();
    let ancestors: Vec<Ancestor> = vec![Rc::new(("section".to_string(), vec![], None, None))];
    let elements = [
        ("div", attrs(&[("class", "card wide"), ("id", "main"), ("data-x", "1")])),
        ("div", attrs(&[("class", "card")])),
        ("span", attrs(&[("class", "other")])),
        ("p", attrs(&[])),
        ("DIV", attrs(&[("class", "card")])),
    ];
    let styles = |engine: &Engine| -> Vec<String> {
        elements
            .iter()
            .map(|(tag, a)| {
                let s = engine.lctx.compute_style_for_element(
                    tag,
                    a,
                    sheets,
                    &vars,
                    &ancestors,
                    &[],
                    SiblingContext::SOLE,
                    None,
                );
                format!("{s:?}")
            })
            .collect()
    };

    let unindexed = styles(&engine);
    let indexed = {
        let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(sheets));
        styles(&engine)
    };
    assert_eq!(indexed, unindexed);
    // The scope uninstalls itself.
    assert!(active_rule_index(sheets).is_none());
}

#[test]
fn a_relayout_over_the_same_selectors_reuses_the_index() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let parse = |css: &str| vec![Stylesheet::parse(css).expect("css")];
    // Each build extracts a fresh copy of the sheets: same selectors,
    // different allocation (and possibly different declarations).
    let first = parse(".a { color: red } #b > p { color: blue }");
    let again = parse(".a { color: green } #b > p { color: blue }");
    let ix = engine.lctx.shared_rule_index(&first, None);
    assert!(Rc::ptr_eq(&ix, &engine.lctx.shared_rule_index(&again, None)));

    // It is installed for the slice at hand, not the one it was built from.
    {
        let _scope = RuleIndexScope::install_for(RuleIndex::source_of(&again), ix.clone());
        assert!(active_rule_index(&again).is_some());
        assert!(active_rule_index(&first).is_none());
    }

    // A changed selector, a dropped rule or a moved sheet boundary rebuilds.
    for css in [
        vec![".a { color: red } #b p { color: blue }"],
        vec![".a { color: red }"],
        vec![".a { color: red }", "#b > p { color: blue }"],
    ] {
        let sheets: Vec<Stylesheet> =
            css.iter().map(|c| Stylesheet::parse(c).expect("css")).collect();
        let rebuilt = engine.lctx.shared_rule_index(&sheets, None);
        assert!(!Rc::ptr_eq(&ix, &rebuilt), "{css:?} reused a stale index");
        assert_eq!(rebuilt.rules.len(), sheets.iter().map(|s| s.rules.len()).sum::<usize>());
    }
}

#[test]
fn attribute_root_and_where_subjects_are_filed_not_universal() {
    // github ships ~2,100 rules the index could not file (936 attribute-
    // first like `[data-color-mode=light][data-light-theme=light]`, 353
    // `:where(.x)`, 286 `:root`), so every element visited all of them:
    // ~1,000 prefilter visits per element and 26 s of cascade live.
    let mut css = String::new();
    for i in 0..300 {
        css.push_str(&format!("[data-miss-{i}] {{ color: red }}\n"));
        css.push_str(&format!("[data-mode=m{i}][data-theme] {{ color: red }}\n"));
        css.push_str(&format!(":where(.miss-{i}, x-miss-{i}) {{ color: red }}\n"));
        css.push_str(&format!(":root {{ --v{i}: 1px }}\n"));
        css.push_str(&format!(":is(.miss-{i}):hover {{ color: red }}\n"));
    }
    css.push_str("[data-hit] { color: blue }\n");
    let sheet = Stylesheet::parse(&css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();

    let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(sheets));
    CANDIDATE_VISITS.with(|n| n.set(0));
    let style = engine.lctx.compute_style_for_element(
        "div",
        &attrs(&[("data-hit", ""), ("class", "card")]),
        sheets,
        &vars,
        &[],
        &[],
        SiblingContext::SOLE,
        None,
    );
    let visits = CANDIDATE_VISITS.with(|n| n.get());

    assert_eq!(style.color, rustkit_css::Color::new(0, 0, 255, 1.0));
    assert!(
        visits <= 1,
        "1,500 attribute / :where / :is / :root rules the element can't \
         match must not be visited; {visits} candidates were"
    );
}

#[test]
fn filing_attribute_and_pseudo_first_subjects_never_changes_a_style() {
    // The shapes the index now files by attribute, by `html`, or by the
    // union of an :is()/:where() list, next to ones it still can't key.
    let css = r#"
        :root { margin-left: 1px }
        :root[data-theme] { margin-right: 2px }
        :scope { padding-left: 3px }
        [data-x] { margin-top: 4px }
        [data-x="1"] { color: green }
        [data-mode=dark][data-theme] { padding-right: 5px }
        [ data-y ~= "a" ] { border-left-width: 6px }
        [data-z|=en] { border-right-width: 7px }
        input[type=text] { padding-top: 8px }
        [href^="https"].card { padding-bottom: 9px }
        :where(.card, ul) { margin-bottom: 10px }
        :is(section .card, span) { border-top-width: 11px }
        :where(section .card) { border-bottom-width: 12px }
        :where(:where(.wide)) { color: purple }
        :is([data-x]):not(.other) { margin-left: 13px }
        :not(.other) { outline-width: 14px }
        :first-child { color: orange }
        * { font-size: 15px }
    "#;
    let sheet = Stylesheet::parse(css).expect("css");
    let sheets = std::slice::from_ref(&sheet);
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let vars = HashMap::new();
    let ancestors: Vec<Ancestor> = vec![Rc::new(("section".to_string(), vec![], None, None))];
    let elements = [
        ("html", attrs(&[("data-theme", "t"), ("data-mode", "dark")])),
        ("div", attrs(&[("class", "card wide"), ("data-x", "1")])),
        ("div", attrs(&[("data-y", "b a"), ("data-z", "en-US")])),
        ("input", attrs(&[("type", "text")])),
        ("a", attrs(&[("href", "https://x"), ("class", "card")])),
        ("span", attrs(&[("class", "other"), ("data-x", "2")])),
        ("ul", attrs(&[])),
        ("p", attrs(&[])),
    ];
    let styles = |engine: &Engine, sib: SiblingContext| -> Vec<String> {
        elements
            .iter()
            .map(|(tag, a)| {
                let s = engine.lctx.compute_style_for_element(
                    tag, a, sheets, &vars, &ancestors, &[], sib, None,
                );
                format!("{s:?}")
            })
            .collect()
    };
    let not_first = SiblingContext { index: 1, count: 2, ..SiblingContext::SOLE };
    for sib in [SiblingContext::SOLE, not_first] {
        let unindexed = styles(&engine, sib);
        let indexed = {
            let _scope = RuleIndexScope::install(engine.lctx.build_rule_index(sheets));
            styles(&engine, sib)
        };
        assert_eq!(indexed, unindexed);
    }
}

#[test]
fn prefilter_never_rejects_a_selector_the_matcher_accepts() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let selectors = [
        "*", ":root", "div", "DIV", "div.a", "div.a.b", ".a", ".a.b", ".b.a", ".a:hover",
        ".a[data-x]", "#main", "#main.a", "div#main", "p", "p, .a", ".z, div",
        ".z, #main", "body div", "body > div.a", "ul li + div", "section ~ .a",
        ":is(.a, .z)", "div:not(.z)", ".a:first-child", "div[data-x=\"1\"]",
        "*.a", "div::before", ".a:after", "[data-x]", ":nth-child(2n+1)",
        "a:hover, div.b", "svg|rect", ".a\\:b", "html body .a",
    ];
    let elements = [
        ("div", attrs(&[("class", "a b"), ("id", "main"), ("data-x", "1")])),
        ("div", attrs(&[("class", "b")])),
        ("DIV", attrs(&[("class", "a")])),
        ("p", attrs(&[])),
        ("html", attrs(&[])),
        ("span", attrs(&[("id", "main.a")])),
    ];
    let ancestors: Vec<Ancestor> = vec![
        Rc::new(("section".to_string(), vec!["a".to_string()], None, None)),
        Rc::new(("body".to_string(), vec![], None, None)),
        Rc::new(("html".to_string(), vec![], None, None)),
    ];
    let siblings = vec![("section".to_string(), vec![], None, ElementState::default())];
    for sel in selectors {
        for (tag, a) in &elements {
            let full = SelectorMatcher.selector_matches(
                sel,
                tag,
                a,
                &ancestors,
                &siblings,
                SiblingContext::SOLE,
            );
            if full {
                assert!(
                    engine.lctx.rule_may_match(sel, tag, a),
                    "prefilter rejected `{sel}` for <{tag} {a:?}>, which the matcher accepts"
                );
            }
        }
    }
    // And it does reject the plain impossible cases.
    assert!(!engine.lctx.rule_may_match(".z", "div", &attrs(&[("class", "a")])));
    assert!(!engine.lctx.rule_may_match("p.a", "div", &attrs(&[("class", "a")])));
    assert!(!engine.lctx.rule_may_match("#nope", "div", &attrs(&[("id", "main")])));
}
