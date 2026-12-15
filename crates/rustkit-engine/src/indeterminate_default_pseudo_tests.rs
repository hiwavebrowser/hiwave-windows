//! INDETERMINATE-DEFAULT-PSEUDO: `:indeterminate` (a checkbox's `indeterminate` property, a radio button whose
//! group has none checked, a `<progress>` without a `value`) and `:default` (a checkbox or radio with the
//! `checked` attribute, an `<option>` with `selected`, a form's first submit button) match as Chrome does, and
//! restyle with the script writes that flip them. Both were always false.
//!
//! Each case is a page, a script step list, and the colour of one element read after load and after every step,
//! as in `has_checked_property_tests` (`on` is `rgb(8, 8, 8)`). The expected rows are Chrome for Testing
//! 148.0.7778.216 (`docs/diagnostics/2026-12-10/indeterminate-default-chrome148-cases.json` holds the cases; the
//! probe is `has-checked-property-probe.mjs` beside it). Run by the headless engine suite
//! (`cargo test -p rustkit-engine --lib --features headless indeterminate_default_pseudo`).

use super::has_checked_property_tests::run;
use super::*;

/// (name, markup, css, target id, steps, Chrome 148 colours: at load, then after each step)
type Case = (&'static str, &'static str, &'static str, &'static str, &'static [&'static str], &'static str);

macro_rules! css {
    ($sel:literal) => {
        concat!($sel, "{color:rgb(8,8,8)}")
    };
}

const CASES: &[Case] = &[
    (
        "ind_checkbox_prop",
        "<input id=i type=checkbox><span id=s></span>",
        css!("input:indeterminate+span"),
        "s",
        &["i.indeterminate=true", "i.indeterminate=false"],
        "off on off",
    ),
    (
        "ind_has",
        "<div id=p><input id=i type=checkbox></div>",
        css!("#p:has(input:indeterminate)"),
        "p",
        &["i.indeterminate=true", "i.indeterminate=false"],
        "off on off",
    ),
    (
        "ind_click_clears",
        "<input id=i type=checkbox><span id=s></span>",
        css!("input:indeterminate+span"),
        "s",
        &["i.indeterminate=true", "i.click()"],
        "off on off",
    ),
    (
        "ind_radio_none",
        "<input id=a type=radio name=g><input id=b type=radio name=g><span id=s></span>",
        css!("#a:indeterminate~span"),
        "s",
        &["b.checked=true", "b.checked=false"],
        "on off on",
    ),
    (
        "ind_radio_preset",
        "<input id=a type=radio name=g checked><input id=b type=radio name=g><span id=s></span>",
        css!("#b:indeterminate~span"),
        "s",
        &["a.checked=false", "b.checked=true"],
        "off on off",
    ),
    // An unnamed radio button is its own group: indeterminate while unchecked (R1 nit 2 on #1867). Chrome 148
    // does not restyle the sibling combinator after the write ("on on"), so the sibling row takes no step.
    (
        "ind_radio_unnamed",
        "<input id=a type=radio><span id=s></span>",
        css!("#a:indeterminate~span"),
        "s",
        &[],
        "on",
    ),
    (
        "ind_radio_unnamed_checked_at_load",
        "<input id=a type=radio checked>",
        css!("#a:indeterminate"),
        "a",
        &["a.checked=false", "a.checked=true"],
        "off on off",
    ),
    (
        "ind_radio_unnamed_subject",
        "<input id=a type=radio>",
        css!("#a:indeterminate"),
        "a",
        &["a.checked=true"],
        "on off",
    ),
    (
        "ind_progress",
        "<progress id=i></progress><span id=s></span>",
        css!("progress:indeterminate+span"),
        "s",
        &["i.setAttribute('value','1')", "i.removeAttribute('value')"],
        "on off on",
    ),
    (
        "ind_text_never",
        "<input id=i><span id=s></span>",
        css!("input:indeterminate+span"),
        "s",
        &["i.indeterminate=true"],
        "off off",
    ),
    (
        "def_checked_attr",
        "<input id=i type=checkbox checked><span id=s></span>",
        css!("input:default+span"),
        "s",
        &["i.checked=false", "i.removeAttribute('checked')", "i.setAttribute('checked','')"],
        "on on off on",
    ),
    (
        "def_option",
        "<div id=p><select id=sel><option id=o1>a<option id=o2 selected>b</select></div>",
        css!("#p:has(#o2:default)"),
        "p",
        &["sel.value='a'", "o2.removeAttribute('selected')"],
        "on on off",
    ),
    (
        "def_submit_first",
        "<form id=f><div id=p><button id=a></button><button id=b></button></div></form>",
        css!("#p:has(#a:default)"),
        "p",
        &["a.type='button'"],
        "on off",
    ),
    (
        "def_submit_second",
        "<form id=f><div id=p><button id=a></button><button id=b></button></div></form>",
        css!("#p:has(#b:default)"),
        "p",
        &["a.type='button'"],
        "off on",
    ),
    (
        "def_submit_input",
        "<form id=f><div id=p><input id=a type=text><input id=b type=submit></div></form>",
        css!("#p:has(#b:default)"),
        "p",
        &[],
        "on",
    ),
    (
        "def_no_form",
        "<div id=p><button id=a></button></div>",
        css!("#p:has(#a:default)"),
        "p",
        &[],
        "off",
    ),
    (
        "def_radio",
        "<input id=a type=radio name=g checked><input id=b type=radio name=g><span id=s></span>",
        css!("#a:default~span"),
        "s",
        &["b.checked=true"],
        "on on",
    ),
    (
        "ind_checkbox_subject",
        "<input id=i type=checkbox>",
        css!("input:indeterminate"),
        "i",
        &["i.indeterminate=true", "i.indeterminate=false"],
        "off on off",
    ),
    (
        "ind_radio_subject",
        "<input id=a type=radio name=g><input id=b type=radio name=g>",
        css!("#a:indeterminate"),
        "a",
        &["b.checked=true", "b.checked=false"],
        "on off on",
    ),
    (
        "def_submit_subject",
        "<form id=f><button id=a></button><button id=b></button></form>",
        css!("#b:default"),
        "b",
        &["a.type='button'"],
        "off on",
    ),
    (
        "ind_far_sibling_descendant",
        "<input id=i type=checkbox><div id=d><span id=s></span></div>",
        css!("#i:indeterminate ~ #d span"),
        "s",
        &["i.indeterminate=true", "i.indeterminate=false"],
        "off on off",
    ),
    (
        "ind_far_sibling_child",
        "<input id=i type=checkbox><div id=d><span id=s></span></div>",
        css!("#i:indeterminate ~ #d > span"),
        "s",
        &["i.indeterminate=true", "i.indeterminate=false"],
        "off on off",
    ),
    (
        "def_far_sibling",
        "<form id=f><button id=a></button><div id=d><span id=s></span></div></form>",
        css!("#a:default ~ #d span"),
        "s",
        &[],
        "on",
    ),
    (
        "def_button_form_missing",
        "<div id=p><form id=f><button id=a form=nope></button></form></div>",
        css!("#p:has(#a:default)"),
        "p",
        &[],
        "off",
    ),
    (
        "def_button_form_other",
        "<div id=p><form id=f><button id=a form=g></button><button id=b></button></form></div><form id=g></form>",
        css!("#p:has(#b:default)"),
        "p",
        &[],
        "on",
    ),
    (
        "ind_radio_outside_member",
        "<div id=p><form id=f><input id=a type=radio name=g></form></div><input id=b type=radio name=g form=f checked>",
        css!("#p:has(#a:indeterminate)"),
        "p",
        &["b.checked=false"],
        "off on",
    ),
    (
        "def_text_checked",
        "<input id=i checked><span id=s></span>",
        css!("input:default+span"),
        "s",
        &[],
        "off",
    ),
];

#[test]
fn indeterminate_and_default_match_and_restyle_as_chrome_148() {
    let bad: Vec<String> = CASES
        .iter()
        .filter_map(|(name, markup, css, target, steps, want)| {
            let got = run(markup, css, target, steps);
            (got != *want).then(|| format!("{name}: got `{got}`, Chrome 148 `{want}`"))
        })
        .collect();
    assert!(bad.is_empty(), "{} of {} cases differ from Chrome 148:\n{}", bad.len(), CASES.len(), bad.join("\n"));
}

/// A script `matches()` of a sibling compound with `:indeterminate` follows the property, with and without a
/// style read in between (Chrome 148: false, true, true).
#[test]
fn script_matches_follows_the_indeterminate_property() {
    let html = "<!doctype html><html><head><style>#i:indeterminate+span{color:rgb(8,8,8)}</style></head><body>\
                <input id=i type=checkbox><span id=s></span></body></html>";
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    engine.load_html(view, html).expect("load_html");
    let ask = "document.getElementById('s').matches('#i:indeterminate+span')";
    let mut seen = Vec::new();
    let mut read = |engine: &mut Engine, script: &str| seen.push(engine.execute_script(view, script).expect("script"));
    read(&mut engine, ask);
    read(&mut engine, &format!("document.getElementById('i').indeterminate = true; {ask}"));
    read(&mut engine, &format!("getComputedStyle(document.getElementById('s')).color; {ask}"));
    assert_eq!(seen, ["Boolean(false)", "Boolean(true)", "Boolean(true)"], "Chrome 148: false true true");
}

/// R1 HOLD 6294379928 / seq 3202 (#1867): the cost. N radio buttons (one group each) and M submit buttons in
/// one form cost one pass over the tree per style build (two visits per element), not a walk of the form per
/// element, so doubling N and M doubles the visits per build; and a document whose sheets never name the
/// pseudo-classes costs none, even after a document that did on the same thread. Run by the headless engine
/// suite (`cargo test -p rustkit-engine --lib --features headless indeterminate_default_pseudo`).
#[test]
fn form_state_costs_one_pass_per_build_and_only_for_the_document_that_names_it() {
    let page = |n: usize, m: usize, style: &str| {
        let mut body = String::from("<form id=f>");
        for i in 0..n {
            body.push_str(&format!("<input type=radio name=g{i}>"));
        }
        for _ in 0..m {
            body.push_str("<button></button>");
        }
        body.push_str("</form>");
        format!("<!doctype html><html><head><style>{style}</style></head><body>{body}</body></html>")
    };
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    let mut per_build = |engine: &mut Engine, n: usize, m: usize, style: &str| -> (usize, usize) {
        FORM_SCAN_COUNTS.with(|c| c.set((0, 0)));
        engine.load_html(view, &page(n, m, style)).expect("load_html");
        FORM_SCAN_COUNTS.with(|c| c.get())
    };
    let named = "input:indeterminate{color:red} button:default{color:red}";
    let (small_visits, small_scans) = per_build(&mut engine, 60, 20, named);
    assert!(small_scans >= 1, "the pseudo-classes are named: a scan ran");
    let elements = 60 + 20 + 6;
    assert!(
        small_visits <= small_scans * 2 * elements,
        "{small_visits} visits in {small_scans} scans of ~{elements} elements"
    );
    let (big_visits, big_scans) = per_build(&mut engine, 120, 40, named);
    let (small_rate, big_rate) = (small_visits as f64 / small_scans as f64, big_visits as f64 / big_scans as f64);
    assert!(
        big_rate < small_rate * 2.5,
        "twice the controls, {small_rate} -> {big_rate} visits per scan: not quadratic"
    );
    let (quiet_visits, quiet_scans) = per_build(&mut engine, 120, 40, "p{color:red}");
    assert_eq!((quiet_visits, quiet_scans), (0, 0), "a document that never names them pays nothing");
}
