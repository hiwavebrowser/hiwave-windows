//! SVG-CUSTOM-PROPS-MEMO: the custom properties an svg presentation attribute's `var()` reads
//! (`svg_custom_properties`) were folded down from the root again for every ancestor of every
//! such element on every pre-pass, and the pre-pass runs after any DOM change. On the rumble.com
//! home replay (157 inline svgs, `fill="var(...)"`) that was 260-330 ms of each ~300 ms svg stage,
//! 95% of the paint map, while the rule walk itself took 10 ms.
//!
//! The cost pin: a text change that touches no svg, no ancestor of one and no custom property
//! folds no node again. The correctness pins: the colours Chrome for Testing 148.0.7778.216 gives
//! the same page (`getComputedStyle(rect).fill`: red under `.th`, green once `.on` is on the
//! ancestor, red again with it off, #ff00ff once the ancestor sets `--c` inline) follow the DOM.
//!
//! Run by: `cargo test -p rustkit-engine --lib --features headless svg_custom_props_memo_tests`.

use super::*;

const BLUE: (u8, u8, u8) = (0, 0, 255);
const RED: (u8, u8, u8) = (255, 0, 0);
const GREEN: (u8, u8, u8) = (0, 255, 0);
const MAGENTA: (u8, u8, u8) = (255, 0, 255);

fn page(icons: usize) -> String {
    let svgs = r#"<svg width="10" height="10"><rect width="10" height="10" fill="var(--c)"/></svg>"#.repeat(icons);
    format!(
        "<!DOCTYPE html><style>:root{{--c:#00f}} .th{{--c:#f00}} .on svg{{--c:#0f0}} body{{margin:0}}</style>\
         <body><p id=\"t\">0</p><div class=\"th\" id=\"a\">{svgs}</div></body>"
    )
}

fn view(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 }).expect("view");
    engine.load_html(view, html).expect("load_html");
    engine.relayout(view).expect("relayout");
    (engine, view)
}

fn run(engine: &mut Engine, view: EngineViewId, script: &str) {
    engine.execute_script(view, script).expect("script");
    engine.relayout(view).expect("relayout");
}

fn fills(engine: &Engine, view: EngineViewId) -> Vec<(u8, u8, u8)> {
    let list = engine.views[&view].display_list.as_ref().expect("display list");
    list.commands
        .iter()
        .filter_map(|c| match c {
            rustkit_layout::DisplayCommand::FillRect { color, .. }
            | rustkit_layout::DisplayCommand::FillPolygon { color, .. } => Some((color.r, color.g, color.b)),
            _ => None,
        })
        .collect()
}

fn folds() -> usize {
    SVG_CUSTOM_FOLDS.with(std::cell::Cell::get)
}

#[test]
fn a_change_that_touches_no_custom_property_folds_none_again() {
    let (mut engine, view) = view(&page(40));
    let before = folds();
    for i in 1..4 {
        run(&mut engine, view, &format!("document.getElementById('t').textContent = '{i}'"));
    }
    let again = folds() - before;
    assert_eq!(again, 0, "three text changes: {again} nodes had their custom properties folded again");
}

#[test]
fn the_custom_properties_follow_the_ancestors_and_their_style() {
    let (mut engine, view) = view(&page(3));
    assert_eq!(fills(&engine, view), vec![RED; 3], "under .th");
    run(&mut engine, view, "document.getElementById('a').className = 'th on'");
    assert_eq!(fills(&engine, view), vec![GREEN; 3], "a descendant rule on the ancestor's class");
    run(&mut engine, view, "document.getElementById('a').className = 'th'");
    assert_eq!(fills(&engine, view), vec![RED; 3], "the class removed");
    run(&mut engine, view, "document.getElementById('a').style.setProperty('--c', '#ff00ff')");
    assert_eq!(fills(&engine, view), vec![MAGENTA; 3], "inline on the ancestor");
    run(&mut engine, view, "document.body.style.setProperty('--c', '#00ffff')");
    assert_eq!(fills(&engine, view), vec![MAGENTA; 3], "the nearer ancestor still wins");
}

/// A custom-property rule that reads `:hover` of an ancestor (Chrome 148: red, green while the
/// pointer is over `.th`, red again once it leaves).
#[test]
fn the_custom_properties_follow_the_pointer() {
    let html = "<!DOCTYPE html><style>:root{--c:#00f} .th{--c:#f00} .th:hover svg{--c:#0f0} body{margin:0}</style>\
                <body><div class=\"th\" style=\"width:100px;height:50px\"><svg width=\"10\" height=\"10\">\
                <rect width=\"10\" height=\"10\" fill=\"var(--c)\"/></svg></div></body>";
    let (mut engine, view) = view(html);
    assert_eq!(fills(&engine, view), vec![RED], "initial");
    engine.mouse_move_at_point(view, 5.0, 5.0);
    engine.relayout(view).expect("relayout");
    assert_eq!(fills(&engine, view), vec![GREEN], "hovered");
    engine.mouse_move_at_point(view, 300.0, 200.0);
    engine.relayout(view).expect("relayout");
    assert_eq!(fills(&engine, view), vec![RED], "left");
}

/// A custom-property rule that reads a sibling (Chrome 148: blue, green once the `<i>` before the
/// svg has the class, blue again with it off).
#[test]
fn the_custom_properties_follow_a_sibling() {
    let html = "<!DOCTYPE html><style>:root{--c:#00f} .m + svg{--c:#0f0} body{margin:0}</style>\
                <body><p id=\"t\">0</p><div><i id=\"m\"></i><svg width=\"10\" height=\"10\">\
                <rect width=\"10\" height=\"10\" fill=\"var(--c)\"/></svg></div></body>";
    let (mut engine, view) = view(html);
    assert_eq!(fills(&engine, view), vec![BLUE], "initial");
    run(&mut engine, view, "document.getElementById('m').className = 'm'");
    assert_eq!(fills(&engine, view), vec![GREEN], "sibling class on");
    run(&mut engine, view, "document.getElementById('t').textContent = '1'");
    assert_eq!(fills(&engine, view), vec![GREEN], "unrelated change");
    run(&mut engine, view, "document.getElementById('m').className = ''");
    assert_eq!(fills(&engine, view), vec![BLUE], "sibling class off");
}

/// Custom-property rules that read `:indeterminate` and `:default` (Chrome for Testing 148.0.7778.216:
/// blue; green once the checkbox before the svg is indeterminate, blue again after; magenta under a
/// default-checked box, blue with its `checked` attribute off, magenta once it is back).
#[test]
fn the_custom_properties_follow_indeterminate_and_default() {
    let html = "<!DOCTYPE html><style>:root{--c:#00f} input:indeterminate + svg{--c:#0f0} \
                input:default + svg.d{--c:#f0f} body{margin:0}</style><body><p id=\"t\">0</p>\
                <div><input type=\"checkbox\" id=\"i\"><svg width=\"10\" height=\"10\">\
                <rect width=\"10\" height=\"10\" fill=\"var(--c)\"/></svg></div>\
                <div><input type=\"checkbox\" id=\"k\" checked><svg class=\"d\" width=\"10\" height=\"10\">\
                <rect width=\"10\" height=\"10\" fill=\"var(--c)\"/></svg></div></body>";
    let (mut engine, view) = view(html);
    assert_eq!(fills(&engine, view), vec![BLUE, MAGENTA], "initial");
    run(&mut engine, view, "document.getElementById('i').indeterminate = true");
    assert_eq!(fills(&engine, view), vec![GREEN, MAGENTA], "indeterminate on");
    run(&mut engine, view, "document.getElementById('t').textContent = '1'");
    assert_eq!(fills(&engine, view), vec![GREEN, MAGENTA], "unrelated change");
    run(&mut engine, view, "document.getElementById('i').indeterminate = false");
    assert_eq!(fills(&engine, view), vec![BLUE, MAGENTA], "indeterminate off");
    run(&mut engine, view, "document.getElementById('k').removeAttribute('checked')");
    assert_eq!(fills(&engine, view), vec![BLUE, BLUE], "default off");
    run(&mut engine, view, "document.getElementById('k').setAttribute('checked', '')");
    assert_eq!(fills(&engine, view), vec![BLUE, MAGENTA], "default on");
}

/// The fold cache is pruned of dead nodes once per doubling of its size, not on every insert past a
/// threshold: with 20,000 live entries a scan per insert is ~12,000 full scans.
#[test]
fn the_fold_cache_prunes_once_per_doubling() {
    let doc = rustkit_dom::Document::parse_html(&format!("<!DOCTYPE html><body>{}</body>", "<i></i>".repeat(20_000)))
        .expect("parse");
    let kept: Vec<_> = (0..60_000).filter_map(|raw| doc.get_node(rustkit_dom::NodeId::new(raw))).collect();
    assert!(kept.len() > 20_000, "{} nodes", kept.len());
    let before = svg_prepass::custom_prunes();
    for n in &kept {
        svg_prepass::custom_keep(n, &Default::default(), 1, Vec::new(), 0, 0, Default::default());
    }
    let scans = svg_prepass::custom_prunes() - before;
    assert!(scans <= 3, "{scans} full scans of the fold cache for 20,000 inserts");
}

/// A `:has` rule whose selector list matches by a different member as the page changes wins by that
/// member's specificity (Chrome for Testing 148.0.7778.216: red through `div:has(.x)` against the
/// plain `#k`, green once `#k:has(.y)` matches too, red again without `.y`).
#[test]
fn a_has_rule_wins_by_the_member_that_matches() {
    let html = "<!DOCTYPE html><style>:root{--c:#00f} div:has(.x), #k:has(.y){--c:#0f0} #k{--c:#f00} \
                body{margin:0}</style><body><div id=\"k\"><i id=\"m\" class=\"x\"></i>\
                <svg width=\"10\" height=\"10\"><rect width=\"10\" height=\"10\" fill=\"var(--c)\"/></svg></div></body>";
    let (mut engine, view) = view(html);
    assert_eq!(fills(&engine, view), vec![RED], "initial");
    run(&mut engine, view, "document.getElementById('m').className = 'x y'");
    assert_eq!(fills(&engine, view), vec![GREEN], "the id member matches");
    run(&mut engine, view, "document.getElementById('m').className = 'x'");
    assert_eq!(fills(&engine, view), vec![RED], "without .y");
}

/// A new document starts the fold cache empty: its keys are node addresses, and the old page's
/// entries are dead weight (or, once a node's allocation is reused, a wrong answer's neighbour).
#[test]
fn a_new_document_empties_the_fold_cache() {
    let (mut engine, view) = view(&page(5));
    assert!(svg_prepass::custom_entries() >= 5, "{} entries after the load", svg_prepass::custom_entries());
    engine.load_html(view, "<!DOCTYPE html><body><p>plain</p></body>").expect("load_html");
    engine.relayout(view).expect("relayout");
    assert_eq!(svg_prepass::custom_entries(), 0, "entries kept from the last document");
}
