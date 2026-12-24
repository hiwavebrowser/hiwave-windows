//! HAS-CHECKED-PROPERTY: a script write to a form control's checkedness (`checked`, an option's selectedness
//! through `select.value`, `selectedIndex` or `option.selected`, `form.reset()`, a click) restyles what
//! `:checked` reaches, and the `:has()` subjects that carry it.
//!
//! Not here, and still wrong on develop: `:default` (always false; no Chrome row yet), `:indeterminate`
//! (the pseudo-class never matches, the IDL property is a plain script field, and a sibling compound with it is
//! left permissive) and `getComputedStyle` of an `<option>` (empty). The Chrome rows for the last two are in the
//! cases file.
//!
//! Each case is a page, a script step list, and the colour of one element read after load and after every
//! step. `on` is `rgb(8, 8, 8)` (the rule applies), `off` is `rgb(0, 0, 0)`. The expected rows are
//! Chrome for Testing 148.0.7778.216 (`docs/diagnostics/2026-12-10/has-checked-property-chrome148-cases.json` holds
//! the cases and the probe that produced them). Run by the headless engine suite
//! (`cargo test -p rustkit-engine --lib --features headless has_checked_property`).

use super::*;

/// (name, markup, css, target id, steps, Chrome 148 colours: at load, then after each step)
type Case = (&'static str, &'static str, &'static str, &'static str, &'static [&'static str], &'static str);

const CASES: &[Case] = &[
    (
        "has_checkbox",
        "<div id=p><input id=i type=checkbox></div>",
        "#p:has(input:checked){color:rgb(8,8,8)}",
        "p",
        &["i.checked=true", "i.checked=false", "i.checked=true"],
        "off on off on",
    ),
    (
        "plain_checkbox",
        "<input id=i type=checkbox><span id=s></span>",
        "input:checked+span{color:rgb(8,8,8)}",
        "s",
        &["i.checked=true", "i.checked=false"],
        "off on off",
    ),
    (
        "has_radio_group",
        "<div id=p><input id=a type=radio name=g checked><input id=b type=radio name=g></div>",
        "#p:has(#a:checked){color:rgb(8,8,8)}",
        "p",
        &["b.checked=true", "a.checked=true"],
        "on off on",
    ),
    (
        "has_radio_second",
        "<div id=p><input id=a type=radio name=g checked><input id=b type=radio name=g></div>",
        "#p:has(#b:checked){color:rgb(8,8,8)}",
        "p",
        &["b.checked=true", "a.checked=true"],
        "off on off",
    ),
    (
        "plain_radio_sibling_unchecked",
        "<input id=a type=radio name=g checked><input id=b type=radio name=g><span id=s></span>",
        "#a:checked~span{color:rgb(8,8,8)}",
        "s",
        &["b.checked=true", "a.checked=true"],
        "on off on",
    ),
    (
        "has_reset",
        "<form id=f><div id=p><input id=i type=checkbox></div></form>",
        "#p:has(input:checked){color:rgb(8,8,8)}",
        "p",
        &["i.checked=true", "f.reset()"],
        "off on off",
    ),
    (
        "has_reset_default_checked",
        "<form id=f><div id=p><input id=i type=checkbox checked></div></form>",
        "#p:has(input:checked){color:rgb(8,8,8)}",
        "p",
        &["i.checked=false", "f.reset()"],
        "on off on",
    ),
    (
        "plain_reset",
        "<form id=f><input id=i type=checkbox><span id=s></span></form>",
        "input:checked+span{color:rgb(8,8,8)}",
        "s",
        &["i.checked=true", "f.reset()"],
        "off on off",
    ),
    (
        "has_click",
        "<div id=p><input id=i type=checkbox></div>",
        "#p:has(input:checked){color:rgb(8,8,8)}",
        "p",
        &["i.click()", "i.click()"],
        "off on off",
    ),
    (
        "has_option_value",
        "<div id=p><select id=sel><option id=o1 value=a>a<option id=o2 value=b>b</select></div>",
        "#p:has(#o2:checked){color:rgb(8,8,8)}",
        "p",
        &["sel.value='b'", "sel.value='a'"],
        "off on off",
    ),
    (
        "has_option_index",
        "<div id=p><select id=sel><option id=o1>a<option id=o2>b</select></div>",
        "#p:has(#o2:checked){color:rgb(8,8,8)}",
        "p",
        &["sel.selectedIndex=1", "sel.selectedIndex=0"],
        "off on off",
    ),
    (
        "has_option_selected",
        "<div id=p><select id=sel><option id=o1>a<option id=o2>b</select></div>",
        "#p:has(#o2:checked){color:rgb(8,8,8)}",
        "p",
        &["o2.selected=true", "o1.selected=true"],
        "off on off",
    ),
    (
        "has_not_checked",
        "<div id=p><input id=i type=checkbox></div>",
        "#p:has(input:not(:checked)){color:rgb(8,8,8)}",
        "p",
        &["i.checked=true", "i.checked=false"],
        "on off on",
    ),
];

/// The colours of `target` at load and after each step, as `on` / `off`. Every read is its own script
/// call after the write, the way a page's next frame reads it.
pub(super) fn run(markup: &str, css: &str, target: &str, steps: &[&str]) -> String {
    let html = format!("<!doctype html><html><head><style>{css}</style></head><body>{markup}</body></html>");
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine.create_headless_view(Bounds::new(0, 0, 400, 300)).expect("headless view");
    engine.load_html(view, &html).expect("load_html");
    let read = format!("getComputedStyle(document.getElementById('{target}')).color");
    let mut seen = Vec::new();
    let mut look = |engine: &mut Engine| {
        let value = engine.execute_script(view, &read).expect("read");
        seen.push(match value.as_str() {
            v if v.contains("rgb(8, 8, 8)") => "on".to_string(),
            v if v.contains("rgb(0, 0, 0)") => "off".to_string(),
            v => v.to_string(),
        });
    };
    look(&mut engine);
    for step in steps {
        // Named controls are globals, as in the Chrome probe.
        let script = format!(
            "(function(){{ var i=document.getElementById('i'),a=document.getElementById('a'),\
             b=document.getElementById('b'),f=document.getElementById('f'),\
             sel=document.getElementById('sel'),o1=document.getElementById('o1'),\
             o2=document.getElementById('o2'); {step}; }})()"
        );
        engine.execute_script(view, &script).expect("step");
        look(&mut engine);
    }
    seen.join(" ")
}

#[test]
fn state_writes_restyle_checked_rules_and_has_subjects_as_chrome_148() {
    let bad: Vec<String> = CASES
        .iter()
        .filter_map(|(name, markup, css, target, steps, want)| {
            let got = run(markup, css, target, steps);
            (got != *want).then(|| format!("{name}: got `{got}`, Chrome 148 `{want}`"))
        })
        .collect();
    assert!(bad.is_empty(), "{} of {} cases differ from Chrome 148:\n{}", bad.len(), CASES.len(), bad.join("\n"));
}
