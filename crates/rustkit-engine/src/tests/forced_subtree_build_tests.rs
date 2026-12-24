//! FORCED-SUBTREE-BUILD: a geometry read after an insert styles and builds the written subtrees
//! and their ancestors, not the page (microsoft trigger map #2925: 121 forced builds walked
//! about 460 elements each where the writes reached a median of 22). The layout pass stays whole;
//! what a forced build charges the script budget (`forced_layout_elements`) is what it walked.
//! Chrome 148 values: docs/diagnostics/2026-12-07/forced-subtree-build/.
//!
//! The splice is `RUSTKIT_RETAINED_STYLES=boxes`'s (option (a), #2927): the tests run in that mode.

use super::*;

const SCRIPT: &str = include_str!("../../../../docs/diagnostics/2026-12-07/forced-subtree-build/script.js");

/// What the two forced builds (the two inserts) are charged: each styles the box, the inserted
/// `p`, its sibling (`.a + p`) and the ancestors (about 7), and lays out the whole tree, charged at
/// 1/8 of an element per box (about 26): about 66 in all, where two full builds charge 413.
const MOST_WALKED: u64 = 80;

fn read(engine: &mut Engine, view: EngineViewId, expr: &str) -> String {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string()
}

fn run(page: &str, root: &str) -> (String, u64, u64) {
    set_retained_styles_for_test(Some(RetainedStyles::Boxes));
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 }).expect("view");
    engine.load_html(view, page).expect("load_html");
    let forced = engine.relayout_stats(view).unwrap().forced_layouts;
    let walked = forced_layout_elements();
    engine.execute_script(view, &format!("var ROOT = {root};\n{SCRIPT}")).unwrap();
    let walked = forced_layout_elements().wrapping_sub(walked);
    let forced = engine.relayout_stats(view).unwrap().forced_layouts - forced;
    set_retained_styles_for_test(None);
    (read(&mut engine, view, "window.__w"), forced, walked)
}

#[test]
fn reads_after_light_dom_inserts_build_the_written_subtrees() {
    let page = include_str!("../../../../docs/diagnostics/2026-12-07/forced-subtree-build/page-light.html");
    let (values, forced, walked) = run(page, "document");
    assert_eq!(values, "80,90,110,2100", "Chrome 148");
    assert_eq!(forced, 2, "each insert's first read lays out");
    assert!(walked <= MOST_WALKED, "the two forced builds walked {walked} elements");
}

#[test]
fn reads_after_shadow_tree_inserts_build_the_written_subtrees() {
    let page = include_str!("../../../../docs/diagnostics/2026-12-07/forced-subtree-build/page-shadow.html");
    let (values, forced, walked) = run(page, "document.getElementById('host').shadowRoot");
    assert_eq!(values, "80,90,110,2100", "Chrome 148");
    assert_eq!(forced, 2, "each insert's first read lays out");
    assert!(walked <= MOST_WALKED, "the two forced builds walked {walked} elements");
}

/// The gate's arm: under `boxes-verify` each forced splice is compared with a full build beside it,
/// and the two forced builds of each case did splice.
#[test]
fn forced_splices_match_a_full_build_under_boxes_verify() {
    for (name, page, root) in [
        ("light", include_str!("../../../../docs/diagnostics/2026-12-07/forced-subtree-build/page-light.html"), "document"),
        ("shadow", include_str!("../../../../docs/diagnostics/2026-12-07/forced-subtree-build/page-shadow.html"), "document.getElementById('host').shadowRoot"),
    ] {
        set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
        let (mismatches, spliced) = (splice_mismatches_for_test(), splices_for_test().0);
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 }).expect("view");
        engine.load_html(view, page).expect("load_html");
        engine.execute_script(view, &format!("var ROOT = {root};\n{SCRIPT}")).unwrap();
        let values = read(&mut engine, view, "window.__w");
        set_retained_styles_for_test(None);
        assert_eq!(values, "80,90,110,2100", "{name}: Chrome 148");
        assert_eq!(splice_mismatches_for_test() - mismatches, 0, "{name}: a forced splice differs from a full build");
        assert!(splices_for_test().0 - spliced >= 2, "{name}: the forced builds did not splice (last miss {:?})", splices_for_test().1);
    }
}

/// A page of 300 boxes with one `#m` to write: what the forced builds of one task walk when it
/// runs `script`.
fn walked_in_one_task(script: &str) -> u64 {
    let mut body = String::from("<!doctype html><body style=margin:0><div id=m style=width:10px></div><div id=h><i>light</i></div>");
    for i in 0..300 {
        body.push_str(&format!("<div class=r>{i}</div>"));
    }
    set_retained_styles_for_test(Some(RetainedStyles::Boxes));
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 }).expect("view");
    engine.load_html(view, &body).expect("load_html");
    let walked = forced_layout_elements();
    engine.execute_script(view, &format!("var m = document.getElementById('m'); {script}")).unwrap();
    let walked = forced_layout_elements().wrapping_sub(walked);
    set_retained_styles_for_test(None);
    walked
}

/// What a small insert and read walks in the same task after `first` and its own forced read:
/// the difference between the task with and without them.
fn walked_after(first: &str) -> u64 {
    let read = format!("{first} m.offsetWidth;");
    let both = format!("{read} var p = document.createElement('p'); p.textContent = 'x'; m.appendChild(p); window.__w = m.offsetHeight;");
    walked_in_one_task(&both).wrapping_sub(walked_in_one_task(&read))
}

/// #2945: a burst past `MUTATION_LOG_CAP` made the log full until the frame took it, so every
/// forced read after it built the page (microsoft: 66 of 101). The forced suffix starts again at
/// each forced build that kept its tree.
#[test]
fn a_forced_read_after_a_write_burst_splices() {
    let cap = rustkit_bindings::MUTATION_LOG_CAP + 100;
    let walked = walked_after(&format!("for (var i = 0; i < {cap}; i++) m.style.width = (10 + i % 50) + 'px';"));
    assert!(walked <= MOST_WALKED, "the forced read after the burst walked {walked} elements");
}

/// #2945: a mark with no log record (`attachShadow`) made every forced read until the frame build
/// in full. Only the forced build that follows it does now.
#[test]
fn a_forced_read_after_an_unlogged_mark_splices_from_the_next_one() {
    let walked = walked_after("var d = document.createElement('div'); document.body.appendChild(d); d.attachShadow({mode: 'open'});");
    assert!(walked <= MOST_WALKED, "the forced read after the unlogged mark's walked {walked} elements");
}

/// A Lit component connecting (microsoft: 30 of 101 forced builds): `attachShadow` on a host in
/// the document, its tree's `adoptedStyleSheets`, its content appended, then a geometry read.
const CONNECT: &str = "var h = document.getElementById('h'); var r = h.attachShadow({mode: 'open'}); \
    var s = new CSSStyleSheet(); s.replaceSync(':host{display:block;width:120px} p{margin:0;height:9px}'); \
    r.adoptedStyleSheets = [s]; var p = document.createElement('p'); p.textContent = 'x'; r.appendChild(p);";

/// #2950: `attachShadow` and a shadow root's `adoptedStyleSheets` marked the page dirty with no log
/// record, so the forced read after them built the page. They are logged as a `Tree` record on the
/// host: the host's flat subtree styles and builds again, nothing else.
#[test]
fn a_forced_read_after_a_component_connects_splices() {
    let before = "m.style.width = '20px'; m.offsetWidth;";
    let walked = walked_in_one_task(&format!("{before} {CONNECT} window.__w = h.offsetWidth;"))
        .wrapping_sub(walked_in_one_task(before));
    assert!(walked <= MOST_WALKED, "the forced read after the component connected walked {walked} elements");
}

/// The same under `boxes-verify`: the splice is the full build, and the read is Chrome's.
#[test]
fn a_component_connecting_splices_like_a_full_build() {
    set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
    let mismatches = splice_mismatches_for_test();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 }).expect("view");
    let splices = splices_for_test().0;
    engine
        .load_html(view, "<!doctype html><body style=margin:0><div id=m>m</div><div id=h><i>light</i></div><div>after</div>")
        .expect("load_html");
    engine
        .execute_script(view, &format!("var m = document.getElementById('m'); m.style.width = '20px'; m.offsetWidth; {CONNECT} \
            window.__w = h.offsetWidth + ',' + h.offsetHeight + ',' + h.nextElementSibling.offsetTop;"))
        .unwrap();
    let _ = engine.relayout(view);
    let mismatches = splice_mismatches_for_test() - mismatches;
    let spliced = splices_for_test().0 - splices;
    set_retained_styles_for_test(None);
    assert_eq!(read(&mut engine, view, "window.__w"), "120,9,27", "Chrome 148");
    assert!(spliced >= 2, "the forced reads spliced ({spliced})");
    assert_eq!(mismatches, 0);
}
