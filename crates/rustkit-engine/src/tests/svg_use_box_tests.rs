//! C2X-SVG-USE-BOX (census2x svg-use-load / svg-use-script BREAK: "sentinel c2x-u0 drawn: expected
//! > 0 x > 0, got 0 x 0"): a `<use>` had no box for script, so its `getBBox()` and
//! `getBoundingClientRect()` were 0x0. Chrome's box is the target's: a symbol's viewBox mapped onto
//! the use's width/height (100% by default), moved by the use's x/y; `getBBox()` leaves the use's
//! own transform out and the client rect counts it. Expected lines:
//! docs/diagnostics/2026-12-10/svg_use_box_cft148.txt, `window.report()` of the page beside it in
//! Chrome for Testing 148.0.7778.216 (tools/parity_oracle/svg_use_box_log.mjs). A percentage x or y
//! resolves against the nearest viewport (its viewBox when it has one); a zero width or height
//! leaves a symbol's viewBox unmapped; a symbol's or svg's own width and height size it when the
//! use sets none. A use that is not rendered (it or an ancestor `display: none`) has no client box
//! (0,0 0x0), and one whose target is `display: none` draws nothing; lengths take units (`1em`,
//! `3pt`); a negative or `auto` use width, or a negative own width, leaves the viewBox unmapped.
//! A sprite under `display: none` still lends its symbols: a use inside a symbol is measured as
//! the copy under the outer use, and drops out only when it or its target is `display: none`.
//! getBBox keeps the geometry under a `display: none` group (only the client rect is 0,0 0x0), a
//! `display: none` child of a target adds nothing, and an SVGRect's fields are floats.

use super::*;

const PAGE: &str = include_str!("../../../../docs/diagnostics/2026-12-10/svg_use_box.html");
const CHROME: &str = include_str!("../../../../docs/diagnostics/2026-12-10/svg_use_box_cft148.txt");

/// Lines still off for a reason outside this row; each must still DIFFER (one that matches comes
/// off the list). Empty: o4 and o5 (`display: none` from a class on a use or its target) came off
/// when #1840 (SVG-CHILD-COMPUTED-STYLE) gave SVG descendants a computed display; batch 207 matched
/// them to Chrome 148 (0x0 boxes). This test now needs #1840 on the tree.
const KNOWN: &[&str] = &[];

fn load() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    engine.load_html(view, PAGE).expect("load");
    (engine, view)
}

#[test]
fn a_use_has_its_targets_box() {
    let (mut engine, view) = load();
    let got = engine
        .execute_script(view, "JSON.stringify(window.report().split('\\n'))")
        .expect("report");
    let got = got.strip_prefix("String(").and_then(|v| v.strip_suffix(')')).unwrap_or(&got).to_string();
    let got: String = serde_json::from_str(&got).expect("a JSON string");
    let got: Vec<String> = serde_json::from_str(&got).expect("a JSON array");
    let expected: Vec<&str> = CHROME.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).collect();
    assert_eq!(expected.len(), 38, "the Chrome report has 38 lines");
    let wrong: Vec<String> = expected
        .iter()
        .enumerate()
        .filter_map(|(i, want)| {
            let listed = KNOWN.iter().any(|k| want.starts_with(k));
            let have = got.get(i).map(String::as_str).unwrap_or("(missing)");
            match (have == *want, listed) {
                (true, false) | (false, true) => None,
                (true, true) => Some(format!("  {have}\n    matches Chromium now: take it off KNOWN")),
                (false, false) => Some(format!("  {have}\n    Chromium: {want}")),
            }
        })
        .collect();
    assert!(wrong.is_empty(), "use boxes differ from Chrome 148:\n{}", wrong.join("\n"));
}

/// #1835 R2: `#n12` is twelve groups, each holding two uses of the next, over one path: 4,096
/// instances. Each target is measured once per call, not once per path through the uses, so a page
/// of nested reuse cannot make getBBox exponential. Counted as reads of the path's `d`.
#[test]
fn nested_reuse_measures_each_target_once() {
    let (mut engine, view) = load();
    let got = engine
        .execute_script(
            view,
            "(function () { var get = Element.prototype.getAttribute, n = 0; \
             Element.prototype.getAttribute = function (name) { if (name === 'd' && this.id === 'n0p') n++; \
             return get.apply(this, arguments); }; \
             var b = document.getElementById('un').getBBox(); \
             Element.prototype.getAttribute = get; \
             return n + ' ' + b.width + 'x' + b.height; })()",
        )
        .expect("count");
    let got = got.strip_prefix("String(").and_then(|v| v.strip_suffix(')')).unwrap_or(&got).trim_matches('"').to_string();
    assert_eq!(got, "1 14x3", "reads of n0p's d during one getBBox, then the box (Chrome: 14x3)");
}
