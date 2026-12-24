//! SHEET-ADD-SCOPED-RESTYLE part A: the rule index is cached per sheet and
//! merged in document order, so a build after one sheet changed indexes that
//! sheet alone (docs/design/SHEET_ADD_SCOPED_RESTYLE.md). On the YouTube
//! replay each of the three sheets that arrive during the load rebuilt the
//! index of all ~19k rules (~160 ms each).
//!
//! Each case changes the page's sheets from script, then checks two things:
//! the cascade follows the change (`#t`'s size) and the build indexed only the
//! sheets whose selectors it had not indexed before. A sheet's index is a
//! function of its selectors alone, so a sheet that comes back (enabled again,
//! its media matching again, moved) is taken from the cache.
//!
//! The engine has no `@import`, so "an import inserted before an existing
//! sheet" is a new `<style>` inserted before one: the same change to the
//! sheet list (a new sheet ahead of existing ones, which all move).

use super::*;

fn read(engine: &mut Engine, view: EngineViewId, expr: &str) -> String {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string()
}

/// `#t` is 10px wide by sheet `a` and 5px high by sheet `b`; sheet `c` does
/// not style it.
const SHEETS: &str = "<style id=a>body{margin:0} #t{width:10px}</style>\
                      <style id=b>#t{height:5px} .q{color:red}</style>\
                      <style id=c>.z{color:blue} .z p{margin:1px}</style>";

fn page() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let html = format!("<html><head>{SHEETS}</head><body><div id=t></div></body></html>");
    engine.load_html(view, &html).expect("load_html");
    (engine, view)
}

fn size(engine: &mut Engine, view: EngineViewId) -> String {
    let w = read(engine, view, "document.getElementById('t').offsetWidth");
    let h = read(engine, view, "document.getElementById('t').offsetHeight");
    format!("{w}x{h}")
}

/// Runs each `(script, size)` step on one page in turn: after the script,
/// `#t` has `size` and the builds indexed `indexed` sheets. Returns what went
/// wrong.
fn steps(steps: &[(&str, &str, usize)]) -> Vec<String> {
    let (mut engine, view) = page();
    assert_eq!(size(&mut engine, view), "10x5", "the page as loaded");
    let mut wrong = Vec::new();
    for (script, want, want_indexed) in steps {
        let [_, before] = rule_index_sheets_for_test();
        engine.execute_script(view, script).expect("script");
        let got = size(&mut engine, view);
        let [_, after] = rule_index_sheets_for_test();
        let indexed = after - before;
        if got != *want || indexed != *want_indexed {
            wrong.push(format!(
                "{script}: #t {got} (want {want}), indexed {indexed} sheets (want {want_indexed})"
            ));
        }
    }
    wrong
}

const B: &str = "var b = document.getElementById('b');";

#[test]
fn insert_rule_and_delete_rule_index_the_changed_sheet_alone() {
    let wrong = steps(&[
        (&format!("{B} b.sheet.insertRule('#t{{height:7px}}', 1)"), "10x7", 1),
        (&format!("{B} b.sheet.deleteRule(1)"), "10x5", 0),
        (&format!("{B} b.sheet.deleteRule(0)"), "10x0", 1),
        (
            "document.getElementById('c').sheet.insertRule('#t{width:12px}', 0)",
            "12x0",
            1,
        ),
    ]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_disabled_or_removed_sheet_leaves_the_index_and_the_rest_is_kept() {
    let wrong = steps(&[
        (&format!("{B} b.sheet.disabled = true"), "10x0", 0),
        (&format!("{B} b.sheet.disabled = false"), "10x5", 0),
        (&format!("{B} b.remove()"), "10x0", 0),
        ("document.getElementById('c').remove()", "10x0", 0),
    ]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_sheets_media_change_keeps_the_index_in_step() {
    let wrong = steps(&[
        // Stops matching: the sheet keeps no rules.
        (&format!("{B} b.media = '(max-width: 100px)'"), "10x0", 0),
        // Matches again: the same selectors as before, from the cache.
        (&format!("{B} b.media = 'screen and (min-width: 100px)'"), "10x5", 0),
        (&format!("{B} b.removeAttribute('media')"), "10x5", 0),
        // `@media` inside a sheet, by CSSOM: a new selector list for it.
        (
            &format!("{B} b.sheet.insertRule('@media (min-width: 100px) {{ #t {{ height: 8px }} }}', 2)"),
            "10x8",
            1,
        ),
    ]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_sheet_inserted_before_others_and_a_reorder_merge_in_document_order() {
    let wrong = steps(&[
        // A new sheet ahead of `b`: `b` still comes later and wins.
        (
            &format!(
                "{B} var x = document.createElement('style'); x.id = 'x'; x.textContent = '#t{{height:9px}}'; \
                 document.head.insertBefore(x, b)"
            ),
            "10x5",
            1,
        ),
        // `b` moved ahead of it: now the new sheet wins. Nothing new to index.
        (
            &format!("{B} document.head.insertBefore(b, document.getElementById('a'))"),
            "10x9",
            0,
        ),
        // And the new sheet moved to the front: `b` wins again.
        (
            "document.head.insertBefore(document.getElementById('x'), document.head.firstChild)",
            "10x5",
            0,
        ),
    ]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What an index holds, as text: everything `index_sheet` files, maps in key
/// order (their iteration order is per map).
fn digest(ix: &RuleIndex) -> String {
    fn keys(k: &[SubjectKey]) -> String {
        k.iter().map(|k| format!("{:?}/{:?}/{:?}/{:?}", k.id, k.tag, k.class, k.attr)).collect::<Vec<_>>().join(",")
    }
    fn buckets(b: &RuleBuckets) -> String {
        let sorted = |m: &HashMap<String, Vec<u32>>| {
            let mut v: Vec<_> = m.iter().collect();
            v.sort();
            format!("{v:?}")
        };
        format!("{} {} {} {} {:?}", sorted(&b.by_id), sorted(&b.by_class), sorted(&b.by_attr), sorted(&b.by_tag), b.universal)
    }
    fn compound(c: &AncestorCompound) -> String {
        format!("{:?}{:?}{:?}{:?}", c.tag, c.classes, c.id, c.attrs)
    }
    fn pointer(p: &PointerReads) -> String {
        let compounds: Vec<_> = p.compounds.iter().map(|c| format!("{}~{}", compound(&c.compound), c.reach)).collect();
        let has: Vec<_> = p
            .has
            .iter()
            .map(|h| format!("{}:{:?}~{}", compound(&h.subject), h.inner.iter().map(compound).collect::<Vec<_>>(), h.reach))
            .collect();
        format!("{compounds:?} {has:?} {} {:?}", p.anywhere, p.anywhere_shape)
    }
    fn sorted<T: Ord + std::fmt::Debug>(v: impl Iterator<Item = T>) -> String {
        let mut v: Vec<T> = v.collect();
        v.sort();
        format!("{v:?}")
    }
    let r = &ix.reads;
    let inv = &r.invalidation;
    let mut out = vec![
        format!("rules {:?}", ix.rules),
        format!("keys {:?}", ix.keys.iter().map(|k| keys(k)).collect::<Vec<_>>()),
        format!(
            "pseudo_keys {:?}",
            ix.pseudo_keys.iter().map(|p| p.iter().map(|k| k.as_ref().map(|k| keys(k))).collect::<Vec<_>>()).collect::<Vec<_>>()
        ),
        format!(
            "pseudo_prepared {:?}",
            ix.pseudo_prepared.iter().map(|p| [p[0].is_some(), p[1].is_some()]).collect::<Vec<_>>()
        ),
        format!("pseudo_specificity {:?}", ix.pseudo_member_specificity),
        format!("specificity {:?} {:?}", ix.specificity, ix.member_specificity),
        format!("prepared {}", ix.prepared.len()),
        format!("main {}", buckets(&ix.main)),
        format!("before {}", buckets(&ix.before)),
        format!("after {}", buckets(&ix.after)),
        format!("positional {:?}", r.positional),
        format!("ids {}", sorted(r.ids.iter())),
        format!("attribute_tests {}", sorted(r.attribute_tests.iter())),
        format!("ancestor_attributes {}", sorted(r.ancestor_attributes.iter())),
    ];
    for (name, p) in [
        ("hover", &r.hover),
        ("active", &r.active),
        ("focus", &r.focus),
        ("focus_within", &r.focus_within),
        ("focus_visible", &r.focus_visible),
    ] {
        out.push(format!("{name} {}", pointer(p)));
    }
    out.push(format!(
        "invalidation {} {} {} {} {} {:?} {} {} {:?} {} {:?} {}",
        sorted(inv.classes.iter()),
        sorted(inv.ids.iter()),
        sorted(inv.attributes.iter()),
        sorted(inv.pseudos.iter()),
        inv.positional,
        inv.positional_targets,
        inv.positional_any,
        inv.has,
        inv.has_subjects,
        inv.has_anywhere,
        inv.empty_targets,
        inv.empty_any,
    ));
    out.push(format!("style_tests {:?} {} defined {}", inv.style_tests, inv.style_tests_unsure, inv.defined));
    out.join("\n")
}

/// Sheets whose selectors read what the index records across sheets: the
/// same pointer compound in two sheets with different reaches, `:has()`,
/// positional and `:empty` targets, attribute tests, pseudo-elements.
const VARIED: [&str; 4] = [
    ".a:hover { color: red } .n:hover + .m { color: red } li:nth-child(2) { color: red } \
     [data-x=\"1\"] { color: red } .p::before { content: 'x' } div:empty { color: red } \
     .h:has(.k:hover) { color: red } a:focus-visible { color: red } #i .j > .k { color: red }",
    ".a:hover ~ .b { color: red } .n:hover { color: red } li:nth-child(2) + li { color: red } \
     [data-x=\"2\"] { color: red } [data-x=\"1\"] { color: red } .p::after { content: 'y' } div:empty { color: red } \
     ::before { content: '' } .q:focus-within .r { color: red } :is(.s, .t:active) { color: red }",
    "", // no rules: indexed as nothing
    "*:hover { color: red } .u ~ .v:last-child { color: red } .w:has(+ .x) { color: red } \
     ul > li:first-child:empty { color: red } [data-y] .z { color: red } .a:hover { color: red }",
];

#[test]
fn an_index_merged_from_parts_is_the_whole_index() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let sheets: Vec<Stylesheet> =
        VARIED.iter().map(|css| Stylesheet::parse(css).unwrap_or_else(|_| Stylesheet::new())).collect();
    assert!(sheets.iter().map(|s| s.rules.len()).sum::<usize>() >= 20, "the sheets parsed");
    let whole = digest(&engine.lctx.build_rule_index(&sheets));
    // Cold, then every part from the cache, then in another order.
    assert_eq!(digest(&engine.lctx.rule_index_from_parts(&sheets)), whole);
    assert_eq!(digest(&engine.lctx.rule_index_from_parts(&sheets)), whole);
    let reversed: Vec<Stylesheet> = sheets.iter().rev().cloned().collect();
    assert_eq!(
        digest(&engine.lctx.rule_index_from_parts(&reversed)),
        digest(&engine.lctx.build_rule_index(&reversed))
    );
}

/// Layer order and importance live outside the index (they are read from the
/// sheets at match time), so a merged index must leave them as a whole build
/// does when sheets change and move. From the #1793 R1 probe: sheet `a`
/// declares `@layer x, y`, so `y` beats `x`; unlayered beats both; a later
/// sheet wins an equal-specificity tie; `!important` in an earlier layer
/// beats it in a later one and beats every normal declaration.
#[test]
fn layer_order_and_importance_across_sheets_follow_every_change() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    engine
        .load_html(
            view,
            "<html><head>\
             <style id=a>body{margin:0} @layer x, y; @layer y {#t{width:20px}} #t{height:5px}</style>\
             <style id=b>@layer x {#t{width:30px}} #t{height:6px}</style>\
             </head><body><div id=t></div></body></html>",
        )
        .expect("load_html");
    let ab = "var a = document.getElementById('a'), b = document.getElementById('b');";
    let mut wrong = Vec::new();
    let mut seen = vec![size(&mut engine, view)];
    for (script, want) in [
        ("document.head.insertBefore(b, a)", "20x5"),
        ("b.sheet.insertRule('#t{width:44px}', 1)", "44x5"),
        ("b.sheet.deleteRule(1)", "20x5"),
        ("a.sheet.disabled = true", "30x6"),
        ("a.sheet.disabled = false", "20x5"),
        ("document.head.appendChild(b)", "20x6"),
        ("b.sheet.insertRule('@layer x { #t { width: 3px !important } }', 0)", "3x6"),
        ("a.sheet.insertRule('@layer y { #t { width: 4px !important } }', a.sheet.cssRules.length)", "3x6"),
        ("a.sheet.insertRule('#t { width: 2px !important }', a.sheet.cssRules.length)", "3x6"),
        ("b.sheet.deleteRule(0)", "4x6"),
    ] {
        engine.execute_script(view, &format!("{ab} {script}")).expect("script");
        let got = size(&mut engine, view);
        if got != want {
            wrong.push(format!("{script}: #t {got} (want {want})"));
        }
        seen.push(got);
    }
    assert_eq!(seen[0], "20x6", "the page as loaded");
    assert!(wrong.is_empty(), "{}\nall: {seen:?}", wrong.join("\n"));
}

/// STYLE-PAINT-CHECK: a merged index answers what custom property uses read, and which `[style]`
/// tests and `:defined` rules there are, as a whole build does. Uses come from declarations,
/// `@keyframes` (a sheet of keyframes alone has no rules, so no part) and `@container` preludes,
/// none of which a part's key (its selectors) covers: the same selectors over other declarations
/// must answer with the new uses, from a warm part cache.
#[test]
fn an_index_merged_from_parts_has_the_whole_indexs_custom_property_uses() {
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    let parse = |css: &[&str]| -> Vec<Stylesheet> {
        css.iter().map(|css| Stylesheet::parse(css).unwrap_or_else(|_| Stylesheet::new())).collect()
    };
    let before = parse(&[
        ".a { color: var(--x) } [style*=\"--q\"] { color: red } x-a:defined { color: red }",
        "@keyframes k { to { transform: var(--t) } }",
        "@container (min-width: 10px) { .b { color: var(--p) } } .c { --f: var(--g) }",
    ]);
    let after = parse(&[
        ".a { width: var(--x) } [style*=\"--q\"] { color: red } x-a:defined { color: red }",
        "@keyframes k { to { left: var(--t) } }",
        "@container (min-width: 10px) { .b { height: var(--p) } } .c { --f: var(--g); margin: var(--f) }",
    ]);
    for sheets in [&before, &after, &before] {
        let whole = engine.lctx.build_rule_index(sheets);
        let merged = engine.lctx.rule_index_from_parts(sheets);
        assert_eq!(digest(&merged), digest(&whole));
        assert!(whole.reads.invalidation.defined && !whole.reads.invalidation.style_tests.is_empty());
        assert_eq!(merged.reads.invalidation.var_uses, whole.reads.invalidation.var_uses);
    }
    assert_ne!(
        engine.lctx.build_rule_index(&before).reads.invalidation.var_uses,
        engine.lctx.build_rule_index(&after).reads.invalidation.var_uses,
        "the edits change what the uses read"
    );
}
