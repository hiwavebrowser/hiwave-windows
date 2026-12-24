//! SHEET-ADD-SCOPED-RESTYLE part B: a sheet that arrives after the load
//! with no rule that can style an element triggers no restyle.
//!
//! YouTube's watch page gets two such sheets after the load (36 and 6
//! `@font-face` rules, nothing else). Each ran `relayout
//! cause=stylesheet_loaded` as a full build, ~48 ms each after part A and
//! ~195 ms before it, to compute the styles it already had.
//!
//! What a sheet like that can still do is declare a web font. A face whose
//! source loads at once (`data:`, a local file) changes text, so that
//! arrival still lays the page out; a remote face is not fetched for a late
//! sheet (only the load fetches remote faces), so it changes nothing yet.

use super::*;
use crate::script_net_tests::{serve_routes, Server};

type Runtime = tokio::runtime::Runtime;

const PAGE: &str = "<!doctype html><html><head></head><body style=margin:0>\
                    <div id=t style=height:10px></div>\
                    <span id=w style='font:20px/20px LateAhem, monospace'>xxxx</span></body></html>";

const AHEM: &[u8] = include_bytes!("../../../rustkit-text/tests/fixtures/Ahem.ttf");

fn served() -> (Engine, EngineViewId, Server, Runtime) {
    use base64::Engine as _;
    // A face whose source is in the sheet loads at once: Ahem (every glyph
    // a 1em square) for the family `#w` already names.
    let data_face = format!(
        "@font-face {{ font-family: LateAhem; src: url(data:font/ttf;base64,{}) format('truetype'); }}",
        base64::engine::general_purpose::STANDARD.encode(AHEM)
    );
    let server = serve_routes(vec![
        ("/held-data-face.css", "text/css", data_face),
        ("/", "text/html", PAGE.to_string()),
        // `/held...` answers after 300 ms (script_net_tests): the link-list
        // relayout runs first, then the arrival's.
        (
            "/held-fonts.css",
            "text/css",
            "@font-face { font-family: Late; src: url(https://fonts.invalid/late.woff2) format('woff2'); }\n\
             @font-face { font-family: Late; font-weight: 700; src: url(https://fonts.invalid/late-bold.woff2); }"
                .to_string(),
        ),
        (
            "/held-unmatched.css",
            "text/css",
            "@media (max-width: 100px) { #t { width: 5px } }\n@font-face { font-family: Late; src: url(/x.woff2); }"
                .to_string(),
        ),
        ("/held-style.css", "text/css", "#t { width: 77px }".to_string()),
        (
            "/held-keyframes.css",
            "text/css",
            "@font-face { font-family: Late; src: url(/x.woff2); } @keyframes late { to { opacity: 0 } }".to_string(),
        ),
        (
            "/held-layer.css",
            "text/css",
            "@layer late { @font-face { font-family: Late; src: url(/x.woff2); } }".to_string(),
        ),
    ]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    (engine, view, server, rt)
}

fn read(engine: &mut Engine, view: EngineViewId, script: &str) -> String {
    let got = engine.execute_script(view, &format!("String({script})")).expect("script");
    got.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&got).to_string()
}

/// Live turns until the link's `load` event fired (the sheet arrived and
/// was applied, or not) or two seconds pass.
fn pump_until_loaded(rt: &Runtime, engine: &mut Engine, view: EngineViewId) -> String {
    let start = std::time::Instant::now();
    loop {
        rt.block_on(engine.pump_live(view, start.elapsed().as_millis() as u64));
        let got = read(engine, view, "window.__loaded");
        if got != "undefined" || start.elapsed() > std::time::Duration::from_secs(2) {
            return got;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Appends a link to `href`, lets the link-list relayout run, then pumps
/// until the sheet's `load`. Returns the `stylesheet_loaded` relayouts the
/// arrival ran, and `#t`'s width after it.
fn arrival(href: &str) -> (u32, String) {
    arrival_reading(href, "document.getElementById('t').offsetWidth")
}

/// As `arrival`, reading `expr` after it.
fn arrival_reading(href: &str, expr: &str) -> (u32, String) {
    let (mut engine, view, _server, rt) = served();
    engine
        .execute_script(
            view,
            &format!(
                "var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '{href}'; \
                 l.onload = function () {{ window.__loaded = 'load'; }}; \
                 l.onerror = function () {{ window.__loaded = 'error'; }}; document.head.appendChild(l);"
            ),
        )
        .expect("insert");
    let before = engine.relayout_stats(view).expect("stats").by_cause.get("stylesheet_loaded");
    assert_eq!(pump_until_loaded(&rt, &mut engine, view), "load", "{href} arrived");
    let after = engine.relayout_stats(view).expect("stats").by_cause.get("stylesheet_loaded");
    let width = read(&mut engine, view, expr);
    (after - before, width)
}

#[test]
fn a_late_sheet_of_font_faces_alone_triggers_no_restyle() {
    assert_eq!(arrival("/held-fonts.css"), (0, "800".to_string()));
}

#[test]
fn a_late_sheet_whose_style_rules_apply_nowhere_here_triggers_no_restyle() {
    assert_eq!(arrival("/held-unmatched.css"), (0, "800".to_string()));
}

/// Guards: a sheet with something that can style an element restyles.
#[test]
fn a_late_sheet_that_can_style_an_element_restyles() {
    assert_eq!(arrival("/held-style.css"), (1, "77".to_string()));
    // `@keyframes` (an animation may name it) and `@layer` (it ranks the
    // layers of every sheet) are not looked into: they restyle.
    assert_eq!(arrival("/held-keyframes.css").0, 1);
    assert_eq!(arrival("/held-layer.css").0, 1);
}

/// Guard: a late sheet of font faces alone still lays the page out when one
/// of its faces loaded (`fonts > 0`): here a `data:` Ahem face for the family
/// `#w` names, so its four 20px glyphs become 80px wide. Without the
/// relayout the text would keep its fallback face until another build.
#[test]
fn a_late_sheet_whose_web_font_loaded_restyles() {
    let (_, fallback) = arrival_reading("/held-fonts.css", "document.getElementById('w').offsetWidth");
    assert_ne!(fallback, "80", "the fallback face is not Ahem-wide");
    assert_eq!(
        arrival_reading("/held-data-face.css", "document.getElementById('w').offsetWidth"),
        (1, "80".to_string())
    );
}

/// Guard: a sheet skipped because its `@media` did not apply restyles once
/// a resize makes it apply (the resize is a full build with every sheet).
#[test]
fn a_skipped_sheet_applies_after_a_resize_makes_its_media_match() {
    let (mut engine, view, _server, rt) = served();
    engine
        .execute_script(
            view,
            "var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/held-unmatched.css'; \
             l.onload = function () { window.__loaded = 'load'; }; document.head.appendChild(l);",
        )
        .expect("insert");
    let before = engine.relayout_stats(view).expect("stats").by_cause.get("stylesheet_loaded");
    assert_eq!(pump_until_loaded(&rt, &mut engine, view), "load");
    let after = engine.relayout_stats(view).expect("stats").by_cause.get("stylesheet_loaded");
    assert_eq!(after - before, 0, "skipped at 800 px");
    assert_eq!(read(&mut engine, view, "document.getElementById('t').offsetWidth"), "800");
    engine.set_view_bounds(view, Bounds { x: 0, y: 0, width: 90, height: 600 }).expect("resize");
    engine.flush_pending_resize(view).expect("flush");
    assert_eq!(read(&mut engine, view, "document.getElementById('t').offsetWidth"), "5");
}
