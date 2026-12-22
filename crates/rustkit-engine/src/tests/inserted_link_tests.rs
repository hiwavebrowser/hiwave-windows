//! Plan row CH2.E20: a `<link rel=stylesheet>` that a script inserts is
//! fetched and its rules apply (HTML, `link` type `stylesheet`: a link that
//! becomes connected obtains its resource; lazy CSS on real sites does this).
//! Until this row the engine looked for stylesheet links once, during the
//! load, so a link a script added was never requested.

use super::*;
use crate::script_net_tests::{serve_routes, Server};

const SHEET: &str = "#t { width: 77px }";

/// One tokio runtime per test: a fetch a live turn starts is bound to the
/// runtime that polled it (`script_net::settle_live`), so every turn of a
/// view, and its load, must come from the same one.
type Runtime = tokio::runtime::Runtime;

fn served_page(page: &str) -> (Engine, EngineViewId, Server, Runtime) {
    let server = serve_routes(vec![
        ("/", "text/html", page.to_string()),
        ("/s.css", "text/css", SHEET.to_string()),
        ("/u.css", "text/css", "#u { width: 55px }".to_string()),
        ("/b.css", "text/css", "#t { width: 55px }".to_string()),
        // `/held...` answers after 300 ms (script_net_tests).
        ("/helds.css", "text/css", SHEET.to_string()),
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

fn width(engine: &mut Engine, view: EngineViewId, id: &str) -> String {
    read(engine, view, &format!("document.getElementById('{id}').offsetWidth"))
}

/// Live turns until `#id` is `want` px wide or two seconds pass.
fn pump_until_width(rt: &Runtime, engine: &mut Engine, view: EngineViewId, id: &str, want: &str) -> String {
    let start = std::time::Instant::now();
    loop {
        rt.block_on(engine.pump_live(view, start.elapsed().as_millis() as u64));
        let got = width(engine, view, id);
        if got == want || start.elapsed() > std::time::Duration::from_secs(2) {
            return got;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Live turns for `ms` milliseconds, whatever they bring.
fn pump_for(rt: &Runtime, engine: &mut Engine, view: EngineViewId, ms: u64) {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(ms) {
        rt.block_on(engine.pump_live(view, start.elapsed().as_millis() as u64));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `var l`: a stylesheet link to `href`, not yet in the document.
fn link(href: &str) -> String {
    format!("var l = document.createElement('link'); l.setAttribute('rel', 'stylesheet'); l.setAttribute('href', '{href}');")
}

const INSERT: &str = "var l = document.createElement('link'); \
    l.setAttribute('rel', 'stylesheet'); l.setAttribute('href', '/s.css'); \
    document.head.appendChild(l);";

#[test]
fn a_link_a_parser_run_script_appends_is_fetched_and_applies() {
    let page = format!(
        "<!doctype html><html><head></head><body style=margin:0>\
         <div id=t style=height:10px></div><script>{INSERT}</script></body></html>"
    );
    let (mut engine, view, server, rt) = served_page(&page);
    let got = pump_until_width(&rt, &mut engine, view, "t", "77");
    assert_eq!(server.served("/s.css").len(), 1, "the inserted sheet is requested once");
    assert_eq!(got, "77", "its rule applies");
}

#[test]
fn a_link_appended_after_the_load_is_fetched_on_a_live_turn() {
    let (mut engine, view, server, rt) =
        served_page("<!doctype html><html><head></head><body style=margin:0><div id=t style=height:10px></div></body></html>");
    assert_eq!(width(&mut engine, view, "t"), "800");
    engine.execute_script(view, INSERT).expect("insert");
    let got = pump_until_width(&rt, &mut engine, view, "t", "77");
    assert_eq!(server.served("/s.css").len(), 1, "the inserted sheet is requested once");
    assert_eq!(got, "77", "its rule applies");
}

#[test]
fn a_link_already_in_the_markup_is_not_fetched_again_when_another_is_added() {
    let (mut engine, view, server, rt) = served_page(
        "<!doctype html><html><head><link rel=stylesheet href=/s.css></head><body style=margin:0>\
         <div id=t style=height:10px></div><div id=u style=height:10px></div></body></html>",
    );
    assert_eq!(width(&mut engine, view, "t"), "77");
    engine
        .execute_script(
            view,
            "var l = document.createElement('link'); l.rel = 'stylesheet'; \
             l.setAttribute('href', '/u.css'); document.head.appendChild(l);",
        )
        .expect("insert");
    let got = pump_until_width(&rt, &mut engine, view, "u", "55");
    assert_eq!(got, "55", "the added sheet applies");
    assert_eq!(width(&mut engine, view, "t"), "77", "the markup sheet still applies");
    assert_eq!(server.served("/s.css").len(), 1, "the markup sheet is not requested again");
    assert_eq!(server.served("/u.css").len(), 1, "the added sheet is requested once");
}

// ---- Cascade order follows the links' document positions (#984 R1 HOLD).
// Chromium 148.0.7778.216 headless, 800x600; every rule is `#t { width }`
// at one specificity, so the last sheet in document order wins. Before
// this, an inserted link's sheet took a slot after every sheet the load
// found and the same URL in two links was one sheet.

const PAGE_B: &str = "<!doctype html><html><head><link id=b rel=stylesheet href=/b.css></head><body style=margin:0>\
    <div id=t style=height:10px></div></body></html>";
const PAGE_AB: &str = "<!doctype html><html><head><link id=a rel=stylesheet href=/s.css><link id=b rel=stylesheet href=/b.css>\
    </head><body style=margin:0><div id=t style=height:10px></div></body></html>";
const PAGE_A: &str = "<!doctype html><html><head><link id=a rel=stylesheet href=/s.css></head><body style=margin:0>\
    <div id=t style=height:10px></div></body></html>";
const BARE: &str = "<!doctype html><html><head></head><body style=margin:0><div id=t style=height:10px></div></body></html>";

#[test]
fn a_link_inserted_before_a_markup_link_cascades_before_it() {
    let (mut engine, view, server, rt) = served_page(PAGE_B);
    assert_eq!(width(&mut engine, view, "t"), "55");
    let script = link("/s.css") + " document.head.insertBefore(l, document.getElementById('b'));";
    engine.execute_script(view, &script).expect("insert");
    pump_for(&rt, &mut engine, view, 600);
    assert_eq!(server.served("/s.css").len(), 1, "the inserted sheet is fetched");
    assert_eq!(width(&mut engine, view, "t"), "55", "Chromium: the markup link, later in the document, wins");
}

#[test]
fn the_same_url_in_a_second_link_is_a_second_sheet_at_its_own_place() {
    let (mut engine, view, server, rt) = served_page(PAGE_AB);
    assert_eq!(width(&mut engine, view, "t"), "55");
    engine
        .execute_script(view, &(link("/s.css") + " document.head.appendChild(l);"))
        .expect("insert");
    let got = pump_until_width(&rt, &mut engine, view, "t", "77");
    assert_eq!(got, "77", "Chromium: the appended copy of the first sheet, last in the document, wins");
    assert_eq!(server.served("/s.css").len(), 1, "one fetch serves both links (Chromium re-requests; either is fine)");
}

#[test]
fn a_removed_link_takes_its_sheet_with_it() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine
        .execute_script(view, &(link("/s.css") + " l.id = 'x'; document.head.appendChild(l);"))
        .expect("insert");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "77"), "77");
    engine.execute_script(view, "document.getElementById('x').remove()").expect("remove");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "800"), "800", "Chromium: the rules go with the link");
}

#[test]
fn a_link_removed_before_its_sheet_lands_never_applies() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine
        .execute_script(view, &(link("/helds.css") + " document.head.appendChild(l); l.remove();"))
        .expect("insert and remove");
    pump_for(&rt, &mut engine, view, 800);
    assert_eq!(width(&mut engine, view, "t"), "800");
}

#[test]
fn a_duplicate_link_keeps_its_sheet_when_the_first_link_goes() {
    let (mut engine, view, server, rt) = served_page(PAGE_A);
    assert_eq!(width(&mut engine, view, "t"), "77");
    engine
        .execute_script(
            view,
            &(link("/s.css") + " document.head.appendChild(l); document.getElementById('a').remove();"),
        )
        .expect("insert and remove");
    pump_for(&rt, &mut engine, view, 600);
    assert_eq!(width(&mut engine, view, "t"), "77", "Chromium: the second link's sheet stays");
    assert_eq!(server.served("/s.css").len(), 1);
}

#[test]
fn moving_a_link_moves_its_sheet_in_the_cascade() {
    let (mut engine, view, server, rt) = served_page(PAGE_AB);
    assert_eq!(width(&mut engine, view, "t"), "55");
    engine
        .execute_script(view, "document.head.appendChild(document.getElementById('a'))")
        .expect("move a after b");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "77"), "77", "a moved after b: a wins");
    engine
        .execute_script(view, "document.head.insertBefore(document.getElementById('a'), document.getElementById('b'))")
        .expect("move a before b");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "55"), "55", "a moved before b: b wins");
    assert_eq!(server.served("/s.css").len(), 1, "a move is not a fetch");
    assert_eq!(server.served("/b.css").len(), 1);
}

#[test]
fn a_links_href_change_swaps_its_sheet() {
    let (mut engine, view, server, rt) = served_page(PAGE_A);
    assert_eq!(width(&mut engine, view, "t"), "77");
    engine
        .execute_script(view, "document.getElementById('a').setAttribute('href', '/b.css')")
        .expect("href b");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "55"), "55", "the new href's sheet replaces the old");
    engine
        .execute_script(view, "document.getElementById('a').setAttribute('href', '/s.css')")
        .expect("href a");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "77"), "77", "and back");
    assert_eq!(server.served("/s.css").len(), 1, "a sheet this document fetched is reused");
    assert_eq!(server.served("/b.css").len(), 1);
}

#[test]
fn document_order_wins_over_fetch_order() {
    // A slow link first, then a fast one inserted before it on a later
    // turn: the fast sheet applies alone, then the slow one lands behind
    // it in the cascade and the fast one (last in the document) stays.
    let (mut engine, view, server, rt) = served_page(BARE);
    engine
        .execute_script(view, &(link("/helds.css") + " l.id = 'slow'; document.head.appendChild(l);"))
        .expect("insert slow");
    pump_for(&rt, &mut engine, view, 50);
    engine
        .execute_script(view, &(link("/b.css") + " document.head.insertBefore(l, document.getElementById('slow'));"))
        .expect("insert fast before");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "55"), "55", "the fast sheet applies first");
    pump_for(&rt, &mut engine, view, 700);
    assert_eq!(server.served("/helds.css").len(), 1);
    assert_eq!(width(&mut engine, view, "t"), "77", "Chromium: the slow link is later in the document and wins");
}

#[test]
fn a_link_that_stops_being_a_stylesheet_drops_its_sheet() {
    let (mut engine, view, _server, rt) = served_page(PAGE_A);
    assert_eq!(width(&mut engine, view, "t"), "77");
    engine
        .execute_script(view, "document.getElementById('a').setAttribute('rel', 'preload')")
        .expect("rel preload");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "800"), "800", "Chromium: no stylesheet link, no sheet");
}

#[test]
fn a_disabled_link_is_not_fetched() {
    let (mut engine, view, server, rt) = served_page(BARE);
    engine
        .execute_script(view, &(link("/s.css") + " l.setAttribute('disabled', ''); document.head.appendChild(l);"))
        .expect("insert disabled");
    pump_for(&rt, &mut engine, view, 600);
    assert_eq!(server.served("/s.css").len(), 0, "Chromium does not request a disabled link's sheet");
    assert_eq!(width(&mut engine, view, "t"), "800");
}

// ---- load / error at a stylesheet link a script inserts (YAHOO-Y1).
// HTML: a `link` that obtained its resource fires `load` at the element, or
// `error` when the fetch or the parse failed; neither bubbles. webpack's
// `loadStylesheet` (every Next.js route with CSS) settles the route's chunk
// promise only from them, with no timeout: yahoo.com's headline links (a
// Next.js `<Link>`) started a navigation that waited on its route's CSS
// forever (2026-12-04). Chrome 148.0.7778.216 headless, the same four
// cases on one page: `existing:load new:load missing:error webpack:load`.

/// Live turns until `window.__ev` lists `n` entries or two seconds pass.
fn pump_until_events(rt: &Runtime, engine: &mut Engine, view: EngineViewId, n: usize) -> String {
    let start = std::time::Instant::now();
    loop {
        rt.block_on(engine.pump_live(view, start.elapsed().as_millis() as u64));
        let got = read(engine, view, "(window.__ev || []).slice().sort().join(' ')");
        if got.split_whitespace().count() >= n || start.elapsed() > std::time::Duration::from_secs(2) {
            return got;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// `var l` (see [`link`]) told to note its `load` / `error` as `label`.
fn noted(label: &str, href: &str) -> String {
    format!(
        "{} l.addEventListener('load', function () {{ __ev.push('{label}:load'); }}); \
         l.addEventListener('error', function () {{ __ev.push('{label}:error'); }}); document.head.appendChild(l);",
        link(href)
    )
}

#[test]
fn a_stylesheet_link_a_script_inserts_fires_load() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine.execute_script(view, &format!("window.__ev = []; {}", noted("new", "/s.css"))).expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "new:load");
}

#[test]
fn a_stylesheet_link_whose_fetch_fails_fires_error() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine.execute_script(view, &format!("window.__ev = []; {}", noted("missing", "/missing.css"))).expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "missing:error");
}

#[test]
fn a_stylesheet_link_to_a_sheet_the_document_has_fires_load() {
    let (mut engine, view, server, rt) = served_page(PAGE_A);
    engine.execute_script(view, &format!("window.__ev = []; {}", noted("existing", "/s.css"))).expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "existing:load");
    assert_eq!(server.served("/s.css").len(), 1, "the sheet the document has is not requested again");
}

/// webpack 5's `loadStylesheet` (mini-css-extract-plugin), as Next.js ships it.
#[test]
fn webpacks_lazy_css_link_settles_its_chunk() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine
        .execute_script(
            view,
            "window.__ev = []; var l = document.createElement('link'); l.rel = 'stylesheet'; l.type = 'text/css'; \
             l.href = '/u.css'; l.onerror = l.onload = function (e) { __ev.push('webpack:' + e.type); }; \
             document.head.appendChild(l);",
        )
        .expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "webpack:load");
}

/// React 19 and Next.js load a route's CSS with `<link rel=preload
/// as=style>` first and wait for its `load` (yahoo.com: five per article
/// route). Chrome 148: `preload:load`, and the sheet the stylesheet link
/// then names is the preload's (one request).
#[test]
fn a_style_preload_a_script_inserts_fires_load_and_feeds_its_stylesheet() {
    let (mut engine, view, server, rt) = served_page(BARE);
    engine
        .execute_script(
            view,
            "window.__ev = []; var p = document.createElement('link'); p.rel = 'preload'; p.as = 'style'; \
             p.setAttribute('as', 'style'); p.href = '/s.css'; \
             p.onload = function () { __ev.push('preload:load'); var l = document.createElement('link'); \
             l.rel = 'stylesheet'; l.href = '/s.css'; l.onload = function () { __ev.push('sheet:load'); }; \
             document.head.appendChild(l); }; p.onerror = function () { __ev.push('preload:error'); }; \
             document.head.appendChild(p);",
        )
        .expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 2), "preload:load sheet:load");
    assert_eq!(pump_until_width(&rt, &mut engine, view, "t", "77"), "77", "the stylesheet applies");
    assert_eq!(server.served("/s.css").len(), 1, "the preload's fetch is the stylesheet's");
}

#[test]
fn a_style_preload_whose_fetch_fails_fires_error() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine
        .execute_script(
            view,
            "window.__ev = []; var p = document.createElement('link'); p.setAttribute('rel', 'preload'); \
             p.setAttribute('as', 'style'); p.setAttribute('href', '/missing.css'); \
             p.onload = function () { __ev.push('preload:load'); }; p.onerror = function () { __ev.push('preload:error'); }; \
             document.head.appendChild(p);",
        )
        .expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "preload:error");
}

/// The markup's own stylesheet link with an `onload` (loadCSS's
/// `media=print onload="this.media='all'"`). Chrome 148: `markup:load`.
#[test]
fn a_stylesheet_link_in_the_markup_fires_load() {
    let (mut engine, view, _server, rt) = served_page(
        "<!doctype html><html><head><script>window.__ev = [];</script>\
         <link rel=stylesheet href=/s.css onload=\"__ev.push('markup:load')\"></head><body style=margin:0>\
         <div id=t style=height:10px></div></body></html>",
    );
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "markup:load");
}

#[test]
fn a_combined_preload_and_stylesheet_fires_once() {
    let (mut engine, view, server, rt) = served_page(
        r#"<!doctype html><script>window.__ev=[]</script>
        <link rel="preload stylesheet" as=style href=/s.css onload="__ev.push('combined:load')">
        <div id=t></div>"#,
    );
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "combined:load");
    assert_eq!(width(&mut engine, view, "t"), "77");
    assert_eq!(server.served("/s.css").len(), 1);
}

// ---- Pins for the once-per-URL bookkeeping (#1661 R1 nits). These pass on
// the fix as Prometheus probed them against Chrome 148; they hold it there.

/// Each link fires once for its URL; another link landing later does not
/// make the first fire again.
#[test]
fn a_stylesheet_link_fires_once_for_its_url() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine.execute_script(view, &format!("window.__ev = []; {}", noted("one", "/s.css"))).expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "one:load");
    engine.execute_script(view, &noted("two", "/u.css")).expect("second insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 2), "one:load two:load");
    pump_for(&rt, &mut engine, view, 300);
    assert_eq!(read(&mut engine, view, "__ev.slice().sort().join(' ')"), "one:load two:load", "no repeat");
}

/// A new `href` is a new fetch of the link's resource: it fires again.
#[test]
fn a_stylesheet_links_href_change_fires_again() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine.execute_script(view, &format!("window.__ev = []; {}", noted("l", "/s.css"))).expect("insert");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 1), "l:load");
    engine.execute_script(view, "l.setAttribute('href', '/missing.css');").expect("re-point");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 2), "l:error l:load");
}

/// Both markup links have outcomes when their events are queued. A's
/// listener replaces B's resource before B's event can go out.
#[test]
fn an_earlier_listener_repointing_a_link_suppresses_its_old_load() {
    let (mut engine, view, _server, rt) = served_page(PAGE_AB);
    engine
        .execute_script(
            view,
            "window.__ev = []; var b = document.getElementById('b'); \
             document.getElementById('a').onload = function () { \
                 __ev.push('a:load'); b.setAttribute('href', '/missing.css'); \
             }; \
             b.onload = b.onerror = function (e) { __ev.push('b:' + e.type); };",
        )
        .expect("listen");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 2), "a:load b:error");
}

/// Even when script keeps a reference to the detached owner, skip it
/// without skipping or redelivering the next link in the batch.
#[test]
fn an_earlier_listener_removing_a_link_skips_only_that_link() {
    let (mut engine, view, _server, rt) = served_page(PAGE_AB);
    engine
        .execute_script(
            view,
            &format!(
                "window.__ev = []; var b = document.getElementById('b'); \
                 document.getElementById('a').onload = function () {{ __ev.push('a:load'); b.remove(); }}; \
                 b.onload = function () {{ __ev.push('b:load'); }}; {}",
                noted("c", "/s.css")
            ),
        )
        .expect("listen");
    assert_eq!(pump_until_events(&rt, &mut engine, view, 2), "a:load c:load");
    rt.block_on(engine.pump_live(view, 16));
    assert_eq!(read(&mut engine, view, "__ev.join(' ')"), "a:load c:load");
}

/// A link removed before its sheet lands hears nothing.
#[test]
fn a_stylesheet_link_removed_before_its_sheet_lands_fires_nothing() {
    let (mut engine, view, _server, rt) = served_page(BARE);
    engine
        .execute_script(view, &format!("window.__ev = []; {} l.remove();", noted("gone", "/helds.css")))
        .expect("insert and remove");
    pump_for(&rt, &mut engine, view, 700);
    assert_eq!(read(&mut engine, view, "__ev.join(' ')"), "");
}

/// A `disabled` link is not fetched and hears nothing.
#[test]
fn a_disabled_stylesheet_link_fires_nothing() {
    let (mut engine, view, server, rt) = served_page(BARE);
    engine
        .execute_script(
            view,
            &format!("window.__ev = []; {}", noted("off", "/u.css")).replace(
                "document.head.appendChild(l);",
                "l.setAttribute('disabled', ''); document.head.appendChild(l);",
            ),
        )
        .expect("insert");
    pump_for(&rt, &mut engine, view, 400);
    assert_eq!(read(&mut engine, view, "__ev.join(' ')"), "");
    assert_eq!(server.served("/u.css").len(), 0, "not fetched");
}

/// A link listener's turn that panics retires the view's script (LIVE-TURN-PANIC-RETIRE): the context may
/// be left mid-call, so the links after it do not fire. This was #1661 R1 hazard 1's test, which pinned
/// the other choice (the later links fire on the next turn, "one:load two:load"): that ran script in the
/// context the panic came out of, and R2 of #1949 asked for the flag instead. The page is dead from there,
/// so a bundler waiting on the second link waits on a page that runs nothing more.
/// The page's markup has both sheets, so the two links inserted here are due in the same turn as the markup
/// links, the first of which panics.
#[test]
fn a_panicking_link_listener_turn_retires_the_view_and_the_other_links_do_not_fire() {
    let (mut engine, view, _server, rt) = served_page(PAGE_AB);
    engine
        .execute_script(view, &format!("window.__ev = []; {} {}", noted("one", "/s.css"), noted("two", "/b.css")))
        .expect("insert");
    crate::link_event_tests_hook::PANIC_AFTER.with(|n| n.set(Some(0)));
    pump_for(&rt, &mut engine, view, 400);
    crate::link_event_tests_hook::PANIC_AFTER.with(|n| n.set(None));
    assert!(engine.script_retired(view), "the panic retired the view");
    let bindings = engine.views.get(&view).and_then(|v| v.doc.bindings.as_ref()).expect("bindings");
    let got = format!("{:?}", bindings.evaluate("(window.__ev || []).slice().sort().join(' ')"));
    assert!(!got.contains("two:"), "the second link did not hear: {got}");
}
