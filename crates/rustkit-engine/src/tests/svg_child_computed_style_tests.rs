//! SVG-CHILD-COMPUTED-STYLE: getComputedStyle of an inline `<svg>`'s descendants. They have no
//! box (the `<svg>` is one replaced box) and were never styled, so a read gave no font-size and no
//! display at all, even for a class rule; scripts that measure SVG (#1835's `<use>` boxes: `em`
//! lengths, a class-set `display: none`) read nothing. The `<svg>` itself reads `inline` (its box
//! is `inline-block` for layout), and an author's `inline-block` reads as written. Expected lines:
//! docs/diagnostics/2026-12-10/svg_child_computed_style_cft148.txt, `window.report()` of the page
//! beside it in Chrome for Testing 148.0.7778.216
//! (tools/parity_oracle/svg_child_computed_style_log.mjs).

use super::*;

const PAGE: &str = include_str!("../../../../docs/diagnostics/2026-12-10/svg_child_computed_style.html");
const CHROME: &str = include_str!("../../../../docs/diagnostics/2026-12-10/svg_child_computed_style_cft148.txt");

#[test]
fn svg_descendants_have_their_computed_style() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    engine.load_html(view, PAGE).expect("load");
    let got = engine
        .execute_script(view, "JSON.stringify(window.report().split('\\n'))")
        .expect("report");
    let got = got.strip_prefix("String(").and_then(|v| v.strip_suffix(')')).unwrap_or(&got).to_string();
    let got: String = serde_json::from_str(&got).expect("a JSON string");
    let got: Vec<String> = serde_json::from_str(&got).expect("a JSON array");
    let expected: Vec<&str> = CHROME.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).collect();
    assert_eq!(expected.len(), 10, "the Chrome report has 10 lines");
    let wrong: Vec<String> = expected
        .iter()
        .enumerate()
        .filter(|(i, want)| got.get(*i).map(String::as_str) != Some(**want))
        .map(|(i, want)| format!("  {}\n    Chromium: {want}", got.get(i).map(String::as_str).unwrap_or("(missing)")))
        .collect();
    assert!(wrong.is_empty(), "computed styles differ from Chrome 148:\n{}", wrong.join("\n"));
}

/// SVG-CHILD-STYLE-READ-NO-BUILD: the first read of an svg's content styles that svg's content,
/// reached down the path to it, and builds nothing else: it built the whole page (census2x
/// svg-inline's style step went from 1.8 to 7.7 ms). Chrome 148.0.7778.216 reads
/// `rgb(0, 128, 0) 12px` (`--dump-dom` of the same page).
#[test]
fn a_read_of_svg_content_builds_only_its_svg() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let page = format!(
        "<!doctype html><style>#t{{color:rgb(0,128,0)}} .s path{{font-size:12px}}</style>{}\
         <div id=t><svg class=s width=20 height=20><g><path id=p d=\"M0 0h10v10z\"/></g></svg></div>",
        "<p>x</p>".repeat(50)
    );
    engine.load_html(view, &page).expect("load");
    let built = built_elements_for_test();
    let got = engine
        .execute_script(view, "var s = getComputedStyle(document.getElementById('p')); s.color + ' ' + s.fontSize")
        .expect("read");
    let built = built_elements_for_test() - built;
    assert_eq!(got, "String(\"rgb(0, 128, 0) 12px\")", "the path's computed style");
    assert!(built < 10, "elements built for the read (the page has 56): {built}");
}

/// #1855 R2: a restyle of svg content whose build misses the svg (here forced: the walk skips its
/// roots) has styled nothing for it, and `style_document` took the svg off the queue at its start.
/// The read must still be Chrome 148.0.7778.216's `rgb(0, 128, 0) 12px`: the svg goes back on the
/// queue and the read takes the full style build.
#[test]
fn a_restyle_that_misses_the_svg_falls_back_to_the_full_build() {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let page = format!(
        "<!doctype html><style>#t{{color:rgb(0,128,0)}} .s path{{font-size:12px}}</style>{}\
         <div id=t><svg class=s width=20 height=20><g><path id=p d=\"M0 0h10v10z\"/></g></svg></div>",
        "<p>x</p>".repeat(50)
    );
    engine.load_html(view, &page).expect("load");
    RESTYLE_SKIP_ROOTS.with(|skip| skip.set(true));
    let got = engine.execute_script(view, "var s = getComputedStyle(document.getElementById('p')); s.color + ' ' + s.fontSize");
    RESTYLE_SKIP_ROOTS.with(|skip| skip.set(false));
    assert_eq!(got.expect("read"), "String(\"rgb(0, 128, 0) 12px\")", "the path's computed style");
}

/// #1855 R2: an svg in a `<details>` is reached through the slot, not as a restyle root, so the
/// restyle cannot show it reached it and the read takes the full style build. Chrome
/// 148.0.7778.216 reads `rgb(0, 128, 0) 12px`, closed or open.
#[test]
fn svg_content_in_details_reads_its_style() {
    for open in ["", " open"] {
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let view = engine
            .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
            .expect("view");
        let page = format!(
            "<!doctype html><style>#t{{color:rgb(0,128,0)}} .s path{{font-size:12px}}</style>{}\
             <div id=t><details{open}><summary>s</summary><svg class=s width=20 height=20><g>\
             <path id=p d=\"M0 0h10v10z\"/></g></svg></details></div>",
            "<p>x</p>".repeat(50)
        );
        engine.load_html(view, &page).expect("load");
        let got = engine
            .execute_script(view, "var s = getComputedStyle(document.getElementById('p')); s.color + ' ' + s.fontSize")
            .expect("read");
        assert_eq!(got, "String(\"rgb(0, 128, 0) 12px\")", "the path's computed style (details{open})");
    }
}
