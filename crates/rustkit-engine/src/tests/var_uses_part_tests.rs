//! VAR-USES-PER-SHEET: what each custom property's uses read (STYLE-PAINT-CHECK's `var_uses`)
//! is noted per sheet, kept under a hash of that sheet's own declarations (and `@keyframes`
//! frames and `@container` preludes), and merged in document order on each build. A build after
//! one sheet changed notes that sheet alone; on the YouTube replay noting the whole list cost
//! ~5.5 ms of extract per build (#1779's timing table).
//!
//! The key is the sheet's content and nothing else, so every CSSOM change to what a sheet says
//! (insertRule, deleteRule, a rule's declarations, replaceSync) gives it another entry, and a
//! disabled sheet leaves the list. Each case below makes one such change, then writes `--x` on
//! `#a` and reads its width: a layout use of `--x` makes the read build (forced 1), paint uses
//! alone answer from the layout (forced 0). The notes count checks that only changed content
//! was noted again.

use super::*;

fn engine_with(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 200 })
        .expect("view");
    engine.load_html(view, page).expect("load_html");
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

fn forced(engine: &Engine, view: EngineViewId) -> u64 {
    engine.relayout_stats(view).unwrap().forced_layouts
}

/// `#a`'s colour reads `--x` (paint); sheet `z` does not use it.
const PAGE: &str = "<html><head><style id=s>body{margin:0} .a{color:var(--x)}</style>\
    <style id=z>.z{color:blue}</style></head><body>\
    <div class=a id=a style='--x:100px;height:10px'>text</div></body></html>";

/// Runs each `(script, forced, noted)` step on one page in turn: after the script settles, a
/// `--x` write then a width read forces `forced` builds, and the builds of the whole step noted
/// `noted` sheets afresh. Returns what went wrong.
fn steps(page: &str, steps: &[(&str, u64, usize)]) -> Vec<String> {
    let (mut engine, view) = engine_with(page);
    let mut wrong = Vec::new();
    for (i, (script, want_forced, want_noted)) in steps.iter().enumerate() {
        let [_, noted_before] = var_uses_sheets_for_test();
        engine.execute_script(view, &format!("{script}; window.__w = document.getElementById('a').offsetWidth;")).unwrap();
        let before = forced(&engine, view);
        let px = 200 + i;
        engine
            .execute_script(
                view,
                &format!("var a = document.getElementById('a'); a.style.setProperty('--x', '{px}px'); window.__w = a.offsetWidth;"),
            )
            .unwrap();
        let n = forced(&engine, view) - before;
        let w = read(&mut engine, view, "window.__w");
        // Settle the write so the next step starts from a built page.
        read(&mut engine, view, "getComputedStyle(document.getElementById('a')).color");
        let [_, noted_after] = var_uses_sheets_for_test();
        let noted = noted_after - noted_before;
        if n != *want_forced || noted != *want_noted {
            wrong.push(format!(
                "{script}: forced {n} (want {want_forced}), width {w}, noted {noted} sheets (want {want_noted})"
            ));
        }
        if *want_forced == 1 && w != px.to_string() && w != "400" {
            wrong.push(format!("{script}: width {w} after --x:{px}px"));
        }
    }
    wrong
}

const S: &str = "var s = document.getElementById('s').sheet, z = document.getElementById('z').sheet";

/// Red first: insertRule, deleteRule and a declaration edit through a rule's `style` each change
/// the answer, and only the edited sheet is noted again; content seen before comes back from
/// the cache.
#[test]
fn cssom_rule_edits_change_the_answer_and_note_the_edited_sheet_alone() {
    let wrong = steps(
        PAGE,
        &[
            // A layout use arrives in `z`.
            (&format!("{S}; z.insertRule('.a{{width:var(--x)}}', 1)"), 1, 1),
            // And leaves: `z` says what it said at load again.
            (&format!("{S}; z.deleteRule(1)"), 0, 0),
            // A declaration of `s`'s `.a` rule edited in place: the same selectors.
            (&format!("{S}; s.cssRules[1].style.setProperty('width', 'var(--x)')"), 1, 1),
            (&format!("{S}; s.cssRules[1].style.removeProperty('width')"), 0, 0),
            // A whole rule's text replaced by delete + insert at the same place.
            (&format!("{S}; s.deleteRule(1); s.insertRule('.a{{padding-left:var(--x)}}', 1)"), 1, 1),
        ],
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A disabled sheet leaves the list, so its uses leave the answer; enabled again, its content is
/// the same, so nothing is noted.
#[test]
fn a_disabled_sheet_leaves_the_answer_and_comes_back_from_the_cache() {
    let wrong = steps(
        PAGE,
        &[
            (&format!("{S}; z.insertRule('.a{{width:var(--x)}}', 1)"), 1, 1),
            (&format!("{S}; z.disabled = true"), 0, 0),
            (&format!("{S}; z.disabled = false"), 1, 0),
        ],
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// replaceSync on an adopted sheet changes its content: noted again, the answer follows.
#[test]
fn replace_sync_on_an_adopted_sheet_changes_the_answer() {
    let wrong = steps(
        PAGE,
        &[
            (
                "window.c = new CSSStyleSheet(); c.replaceSync('.a{outline-color:var(--x)}'); document.adoptedStyleSheets = [c]",
                0,
                1,
            ),
            ("c.replaceSync('.a{width:var(--x)}')", 1, 1),
            ("c.replaceSync('.a{outline-color:var(--x)}')", 0, 0),
        ],
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Sheets the per-sheet path must answer exactly as the whole-list walk does: declarations,
/// `@keyframes`, `@container` preludes, custom properties feeding others across sheets, names in
/// odd places, case, an empty sheet and a sheet of keyframes alone.
const REPRESENTATIVE: [&str; 6] = [
    ".a { color: var(--x); background: linear-gradient(var(--c1), var(--c2, red)) } \
     .b { --f: var(--g); margin: var(--f) } .c { transform: translate(var(--tx), 0) }",
    "@keyframes k { from { opacity: var(--o) } to { left: var(--t) } } \
     @container (min-width: 10px) { .b { height: var(--p) } } @container style(--q: 1) { .d { color: red } }",
    "",
    "@keyframes only { to { transform: var(--T) } }",
    ".e { --G: var(--Fx); width: VAR(--Fx); fill: var(--g) } .f { content: '--not-a-use' } \
     .g { stroke: var(--x) ; padding: calc(var(--x) * 2) }",
    ":root { --x: 1px; --c1: red } .h { border-color: var(--c1) var(--c2) } .i { --f: var(--x) }",
];

fn parse(css: &[&str]) -> Vec<Stylesheet> {
    css.iter().map(|css| Stylesheet::parse(css).unwrap_or_else(|_| Stylesheet::new())).collect()
}

/// Honesty condition (c): the cached path's answer is the whole-list walk's, cold, warm, in
/// another order, and after one sheet changes.
#[test]
fn the_per_sheet_answer_is_the_whole_list_answer() {
    let sheets = parse(&REPRESENTATIVE);
    let whole = sheets_var_uses(&sheets);
    assert!(whole != crate::style_paint_check::VarUses::default(), "the sheets use custom properties");
    assert_eq!(*cached_sheets_var_uses(&sheets), whole, "cold");
    assert_eq!(*cached_sheets_var_uses(&sheets), whole, "warm");
    let reversed: Vec<Stylesheet> = sheets.iter().rev().cloned().collect();
    assert_eq!(*cached_sheets_var_uses(&reversed), sheets_var_uses(&reversed), "reversed");
    let mut edited = REPRESENTATIVE;
    edited[0] = ".a { color: var(--x); background: linear-gradient(var(--c1), var(--c2, red)) } \
     .b { --f: var(--g); margin: var(--f) } .c { left: var(--tx) }";
    let edited = parse(&edited);
    let answer = cached_sheets_var_uses(&edited);
    assert_eq!(*answer, sheets_var_uses(&edited), "one sheet edited");
    assert_ne!(*answer, whole, "the edit changes what --tx's uses read");
}
