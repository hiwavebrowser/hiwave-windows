//! C2X-ROOT-CLASS-PAINT: a class written on `<html>` or `<body>` whose rules set only paint
//! properties (`.alt .z1 { color }`, the census2x elements pages' toggle phase) moves no box. A
//! geometry read after it answers from the published layout (no forced layout), and the relayout
//! when script settles restyles the written element's subtree and paints it without a layout.
//! Before, the read built and laid out the whole document and the relayout went
//! `full_reason=root_or_body`: about 0.8 s of each elements page's 46 ms phase in Chrome.
//!
//! A class whose rules set anything else (a width, a custom property), or a page with a selector
//! on the `class` attribute, keeps the build.
//!
//! Values: Chrome for Testing 148.0.7778.216, 400x200, the same pages.

use super::*;

fn engine_with(css: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    let page = format!(
        "<html><head><style>{css}</style></head><body>\
         <div id=a class=z1 style='width:100px'>one <b id=b class=z2>two</b></div>\
         <span class='z1 z3' id=s style='display:inline-block'>three</span></body></html>"
    );
    engine.load_html(view, &page).expect("load_html");
    (engine, view)
}

fn read(engine: &mut Engine, view: EngineViewId, expr: &str) -> String {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string()
}

fn stats(engine: &Engine, view: EngineViewId) -> RelayoutStats {
    engine.relayout_stats(view).unwrap().clone()
}

const COLOUR: &str = "body{margin:0} .z1{color:rgb(10,20,30)} .alt .z1{color:rgb(200,0,0)} \
    .alt .z2{background-color:rgb(0,0,200)} .z3{width:40px}";

/// Chrome: `100,40,rgb(200, 0, 0),rgb(0, 0, 200),rgb(200, 0, 0)`.
#[test]
fn a_root_class_that_switches_only_colours_forces_no_layout() {
    let (mut engine, view) = engine_with(COLOUR);
    let before = stats(&engine, view);
    engine
        .execute_script(
            view,
            "document.documentElement.classList.add('alt');\
             var a = document.getElementById('a'), s = document.getElementById('s');\
             window.__w = [a.offsetWidth, s.getBoundingClientRect().width].join();",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "100,40");
    let after = stats(&engine, view);
    assert_eq!(after.forced_layouts - before.forced_layouts, 0, "the class switches colours only: no box moves");
    assert!(after.relayouts > before.relayouts, "the engine still paints the write when script settles");
    assert_eq!(
        read(
            &mut engine,
            view,
            "[getComputedStyle(document.getElementById('a')).color, \
              getComputedStyle(document.getElementById('b')).backgroundColor, \
              getComputedStyle(document.getElementById('s')).color].join()"
        ),
        "rgb(200, 0, 0),rgb(0, 0, 200),rgb(200, 0, 0)"
    );
}

/// The relayout after the write builds the page for its new styles and keeps the laid-out boxes: a
/// skipped layout, on the script short path. The first such write in a document lays out and keeps
/// its build to compare the next one with (#1825 R2 note: no tree is kept from the load on).
#[test]
fn the_relayout_after_it_paints_without_a_layout() {
    let (mut engine, view) = engine_with(COLOUR);
    let first = stats(&engine, view);
    engine
        .execute_script(view, "document.documentElement.classList.add('alt'); window.__h = document.getElementById('a').offsetWidth;")
        .unwrap();
    let before = stats(&engine, view);
    assert_eq!(before.layouts_skipped - first.layouts_skipped, 0, "the first write lays out");
    assert_eq!(before.forced_layouts - first.forced_layouts, 0, "and its read still does not");
    engine
        .execute_script(view, "document.documentElement.classList.remove('alt'); window.__h = document.getElementById('a').offsetWidth;")
        .unwrap();
    let after = stats(&engine, view);
    assert_eq!(
        after.layouts_skipped - before.layouts_skipped,
        1,
        "relayouts {}, script restyles {}, last miss {:?}",
        after.relayouts - before.relayouts,
        after.script_restyles - before.script_restyles,
        last_restyle_miss_for_test()
    );
    assert_eq!(after.script_restyles - before.script_restyles, 1);
}

/// The short path paints what the full rebuild paints, through two toggles.
#[test]
fn the_short_path_paints_what_the_full_rebuild_paints() {
    let lists = |on: bool| {
        set_script_restyle_for_test(on);
        let (mut engine, view) = engine_with(COLOUR);
        let mut out = Vec::new();
        for _ in 0..2 {
            engine
                .execute_script(view, "document.documentElement.classList.toggle('alt'); window.__h = document.getElementById('a').offsetWidth;")
                .unwrap();
            out.push(format!("{:?}", engine.views[&view].display_list.as_ref().expect("display list").commands));
        }
        set_script_restyle_for_test(true);
        out
    };
    let (short, full) = (lists(true), lists(false));
    for (i, (a, b)) in short.iter().zip(&full).enumerate() {
        assert!(a == b, "toggle {i}: the short path's display list differs from the full rebuild's");
    }
}

/// Chrome: `100,rgb(0, 128, 0)`.
#[test]
fn a_body_class_that_switches_only_a_colour_forces_no_layout() {
    let (mut engine, view) = engine_with("body{margin:0} .z1{color:rgb(10,20,30)} .dark .z1{color:rgb(0,128,0)}");
    // The first write lays out and keeps its build; the next ones paint without a layout.
    for (round, colour) in ["rgb(0, 128, 0)", "rgb(10, 20, 30)", "rgb(0, 128, 0)"].into_iter().enumerate() {
        let before = stats(&engine, view);
        engine
            .execute_script(view, "document.body.classList.toggle('dark'); window.__w = document.getElementById('a').offsetWidth;")
            .unwrap();
        assert_eq!(read(&mut engine, view, "window.__w"), "100");
        let after = stats(&engine, view);
        assert_eq!(after.forced_layouts - before.forced_layouts, 0, "round {round}");
        assert_eq!(
            after.layouts_skipped - before.layouts_skipped,
            u32::from(round > 0),
            "round {round}, last miss {:?}",
            last_restyle_miss_for_test()
        );
        assert_eq!(read(&mut engine, view, "getComputedStyle(document.getElementById('a')).color"), colour, "round {round}");
    }
}

/// Chrome: `80,rgb(200, 0, 0)`. A rule naming the class sets a width: the read lays out.
#[test]
fn a_root_class_whose_rule_sets_a_width_still_lays_out() {
    let (mut engine, view) =
        engine_with("body{margin:0} .z1{color:rgb(10,20,30)} .alt .z1{color:rgb(200,0,0)} .alt .z3{width:80px}");
    let before = stats(&engine, view);
    engine
        .execute_script(
            view,
            "document.documentElement.classList.add('alt'); var s = document.getElementById('s');\
             window.__w = [s.offsetWidth, getComputedStyle(s).color].join();",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "80,rgb(200, 0, 0)");
    assert_eq!(stats(&engine, view).forced_layouts - before.forced_layouts, 1);
}

/// Chrome: `105,105,5px`. A selector on the `class` attribute can match on any class written, so
/// the class names alone do not say what the write switches.
#[test]
fn a_selector_on_the_class_attribute_keeps_the_layout() {
    let (mut engine, view) = engine_with(
        "body{margin:0} .z1{color:rgb(10,20,30)} .alt .z1{color:rgb(200,0,0)} html[class*=al] #a{padding-left:5px}",
    );
    let before = stats(&engine, view);
    engine
        .execute_script(
            view,
            "document.documentElement.classList.add('alt'); var a = document.getElementById('a');\
             window.__w = [a.offsetWidth, a.getBoundingClientRect().width, getComputedStyle(a).paddingLeft].join();",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "105,105,5px");
    assert_eq!(stats(&engine, view).forced_layouts - before.forced_layouts, 1);
}

/// A custom property is not paint: `--c` can be read by any property.
#[test]
fn a_root_class_that_sets_a_custom_property_still_lays_out() {
    let (mut engine, view) = engine_with("body{margin:0} #s{width:var(--w,40px)} .alt{--w:60px}");
    let before = stats(&engine, view);
    engine
        .execute_script(view, "document.documentElement.classList.add('alt'); window.__w = document.getElementById('s').offsetWidth;")
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "60");
    assert_eq!(stats(&engine, view).forced_layouts - before.forced_layouts, 1);
}

/// Chrome: `80`. The rule index is reused while the selectors stay the same; a CSSOM edit that
/// gives a colour-only rule a width keeps its selector, and the class it names switches layout now.
#[test]
fn a_declaration_edit_that_adds_a_width_makes_the_class_lay_out() {
    let (mut engine, view) = engine_with("body{margin:0} .z1{color:rgb(10,20,30)} .alt .z3{color:rgb(200,0,0)}");
    engine
        .execute_script(view, "document.styleSheets[0].cssRules[2].style.width = '80px'; window.__w0 = document.getElementById('s').offsetWidth;")
        .unwrap();
    let before = stats(&engine, view);
    engine
        .execute_script(view, "document.documentElement.classList.add('alt'); window.__w = document.getElementById('s').offsetWidth;")
        .unwrap();
    assert_eq!(read(&mut engine, view, "window.__w"), "80");
    assert_eq!(stats(&engine, view).forced_layouts - before.forced_layouts, 1);
}

/// The canvas takes the root's or body's background (css-backgrounds-3 §2.11.2): a root class that
/// switches the body's background colour paints the canvas as the full rebuild does.
#[test]
fn a_root_class_that_switches_the_body_background_paints_the_canvas() {
    let css = "body{margin:0;background-color:rgb(255,255,255)} .alt body{background-color:rgb(20,20,60)} \
               .alt .z1{color:rgb(240,240,240)}";
    let lists = |on: bool| {
        set_script_restyle_for_test(on);
        let (mut engine, view) = engine_with(css);
        // On, off, on: the first write lays out, the next two take the short path.
        for _ in 0..3 {
            engine
                .execute_script(view, "document.documentElement.classList.toggle('alt'); window.__h = document.getElementById('a').offsetWidth;")
                .unwrap();
        }
        let skipped = engine.relayout_stats(view).unwrap().layouts_skipped;
        set_script_restyle_for_test(true);
        (format!("{:?}", engine.views[&view].display_list.as_ref().expect("display list").commands), skipped)
    };
    let ((short, skipped), (full, _)) = (lists(true), lists(false));
    assert!(skipped >= 1, "the short path ran");
    assert!(short == full, "the short path's display list differs from the full rebuild's");
}

/// Chrome: `90,rgb(200, 0, 0)`. #1825 R2: one write that changes a colour-only class and a layout
/// class on the same element is a layout write. Filed class by class, the element was marked as a
/// paint-only write, and the relayout (no kept tree yet) copied the new colours onto the old boxes:
/// the width stayed 40.
#[test]
fn a_write_of_a_colour_class_and_a_width_class_together_lays_out() {
    for write in [
        "s.className = 'z1 z3 alt wide'",
        "s.classList.add('alt', 'wide')",
        "s.setAttribute('class', 'z1 z3 alt wide')",
        // Two writes in one turn: a colour class, then a width class.
        "s.classList.toggle('alt'); s.classList.toggle('wide')",
        "s.classList.toggle('wide'); s.classList.toggle('alt')",
    ] {
        let (mut engine, view) =
            engine_with("body{margin:0} .alt{color:rgb(200,0,0)} .z3{width:40px} .wide{width:90px}");
        engine
            .execute_script(view, &format!("var s = document.getElementById('s'); {write};"))
            .unwrap();
        assert_eq!(
            read(&mut engine, view, "[document.getElementById('s').offsetWidth, getComputedStyle(document.getElementById('s')).color].join()"),
            "90,rgb(200, 0, 0)",
            "{write}"
        );
    }
}

/// The same with a forced read of another element between the write and the relayout: the read's
/// layout is not the published one, and the relayout still lays out.
#[test]
fn a_mixed_class_write_with_a_forced_read_before_the_relayout_lays_out() {
    let (mut engine, view) = engine_with("body{margin:0} .alt{color:rgb(200,0,0)} .z3{width:40px} .wide{width:90px}");
    engine
        .execute_script(
            view,
            "var s = document.getElementById('s'); s.className = 'z1 z3 alt wide';\
             window.__f = document.getElementById('a').offsetWidth;",
        )
        .unwrap();
    assert_eq!(read(&mut engine, view, "document.getElementById('s').offsetWidth"), "90");
}

/// Chrome: `66,86,86` (the generated text grows). #1825 R2: a rule that reads the `class`
/// attribute in a declaration (`content: attr(class)`) switches layout on any class write,
/// colour-only class or not. RustKit draws no `attr()` content yet (`content_string` gives up on
/// it), so the widths are not compared: the read lays out and the relayout lays out, as for any
/// layout write.
#[test]
fn a_rule_reading_attr_class_makes_a_colour_class_lay_out() {
    let (mut engine, view) = engine_with("body{margin:0} .alt{color:rgb(200,0,0)} #s::before{content:attr(class)}");
    let before = stats(&engine, view);
    engine
        .execute_script(
            view,
            "var s = document.getElementById('s'); s.classList.add('alt'); window.__w = s.offsetWidth;",
        )
        .unwrap();
    let after = stats(&engine, view);
    assert_eq!(after.forced_layouts - before.forced_layouts, 1, "the read after the write lays out");
    assert_eq!(after.layouts_skipped - before.layouts_skipped, 0, "the relayout lays out");
}

/// Chrome: `90`. #1825 R1: the whole-page paint path for a root or body class compares the page's
/// new styles with the tree the published layout was built from, not only the boxes' shape. Here
/// the test trusts every class as paint only (`trust_paint_classes_for_test`), so only that compare
/// stands between a width class on body and a stale width.
#[test]
fn the_whole_page_paint_path_compares_styles_not_only_shape() {
    crate::restyle_invalidation::trust_paint_classes_for_test(true);
    let (mut engine, view) = engine_with("body{margin:0} .z3{width:40px} .wide #s{width:90px}");
    // A first body class write (no rule names it) lays out and keeps its build for the compare.
    engine.execute_script(view, "document.body.className = 'plain';").unwrap();
    engine.execute_script(view, "document.body.className = 'wide';").unwrap();
    let width = read(&mut engine, view, "document.getElementById('s').offsetWidth");
    crate::restyle_invalidation::trust_paint_classes_for_test(false);
    assert_eq!(width, "90", "last miss {:?}", last_restyle_miss_for_test());
}
