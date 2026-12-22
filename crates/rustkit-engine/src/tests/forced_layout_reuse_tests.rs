//! FORCED-LAYOUT-REUSE: a task that writes and then reads geometry builds
//! and lays out the document once. The read's forced layout builds it; the
//! relayout at the end of the task paints that tree instead of building the
//! same document again (census2x `elements-load-2x`, every mutate phase).
//!
//! The relayout still builds whenever something the forced build read has
//! changed since the read: a test per source below. Each runs the same task
//! with nothing changed first, on the same engine, which reuses; then the
//! change, which builds for the reason that source gives (the outcome the
//! relayout noted, `forced_reuse::note`), so each shows its own guard.
//! `verify` mode builds in full beside every reuse and compares the trees.
//!
//! Runs in: `cargo test -p rustkit-engine --lib --features headless forced_layout_reuse_tests`
//! (the headless engine suite, gate stage 1).

use super::*;
use crate::work_counters::{force_on_for_this_thread, work_counters, WorkCounters};

/// Forty rows, a fixed-width target, a control, a sticky bar and an element
/// scroller. Every rule a test below switches on is here from the start.
const PAGE: &str = "<!doctype html><html><head><style id=s>\
    body { margin: 0 } .row { height: 10px; margin: 1px } .alt .row { color: red }\
    #stick { position: sticky; top: 0; height: 10px }\
    #t { width: 100px; height: 10px }\
    @media (max-width: 350px) { #t { width: 53px } }\
    #t:hover { width: 54px }\
    #f { width: 100px } #f:focus { width: 55px }\
    #box { height: 30px; overflow: auto } #box div { height: 100px }\
    .tr { transition: width 1s linear }\
    @keyframes grow { to { width: 200px } } .an { animation: grow 1s linear 10s }\
    </style></head><body><div id=stick></div><div id=t></div><input id=f><div id=box><div></div></div>\
    <div id=list></div><div style='height: 2000px'></div>\
    <script>for (var i = 0; i < 40; i++) { var d = document.createElement('div'); d.className = 'row';\
      d.textContent = 'row ' + i; document.getElementById('list').appendChild(d); }</script>\
    </body></html>";

/// A write the forced read and the frame both build in full (a class on the
/// root restyles the document), then the read. The root's `cursor` goes with the class: a class
/// whose rules set colours only, or none, moves no box and forces no read (C2X-ROOT-CLASS-PAINT).
const WRITE_READ: &str = "var r = document.documentElement; r.classList.toggle('alt');\
    r.style.cursor = r.classList.contains('alt') ? 'default' : ''; window.__h = document.body.offsetHeight;";

/// The default path whatever the environment says: reuse on and incremental layout off (a suite
/// run with `RUSTKIT_INCREMENTAL_LAYOUT=verify` builds in full beside every reuse instead, which
/// these tests count as none).
fn default_modes() {
    forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::On));
    incremental_layout::set_mode_for_test(Some(incremental_layout::Mode::Off));
}

fn engine_with(page: &str) -> (Engine, EngineViewId) {
    default_modes();
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    engine.load_html(view, page).expect("load_html");
    (engine, view)
}

fn counted(engine: &mut Engine, view: EngineViewId, script: &str) -> WorkCounters {
    let before = work_counters().expect("counting is on");
    engine.execute_script(view, script).expect("script");
    work_counters().expect("counting is on").since(&before)
}

/// A number script reads from the view as laid out now.
fn number(engine: &mut Engine, view: EngineViewId, expr: &str) -> f64 {
    let value = engine.execute_script(view, &format!("String({expr})")).unwrap();
    let text = value
        .strip_prefix("String(\"")
        .and_then(|v| v.strip_suffix("\")"))
        .unwrap_or(&value)
        .to_string();
    text.parse().unwrap_or_else(|_| panic!("{expr} read {value}"))
}

fn reuses(engine: &Engine, view: EngineViewId) -> u32 {
    engine.views.get(&view).unwrap().lay.forced_reuses.get()
}

/// What one task did with its forced tree: the reuses, and the last outcome noted for it (`-`
/// when none was). No tree outlives the task.
type Outcome = (u32, &'static str);

fn outcome_since(engine: &Engine, view: EngineViewId, before: u32) -> Outcome {
    let lay = &engine.views.get(&view).unwrap().lay;
    assert!(lay.forced_tree.borrow().is_none(), "the task's end drops its forced tree");
    let last = forced_reuse::take_outcomes().last().copied().unwrap_or("-");
    (reuses(engine, view) - before, last)
}

/// `script` as one task.
fn run(engine: &mut Engine, view: EngineViewId, script: &str) -> Outcome {
    let before = reuses(engine, view);
    forced_reuse::take_outcomes();
    engine.execute_script(view, script).expect("script");
    outcome_since(engine, view, before)
}

/// One task: `WRITE_READ`, then `after` in the same task.
fn task(engine: &mut Engine, view: EngineViewId, after: &str) -> Outcome {
    run(engine, view, &format!("{WRITE_READ}{after}"))
}

/// `WRITE_READ` with `between` run after the script and before the task's relayout.
fn held(engine: &mut Engine, view: EngineViewId, between: impl FnOnce(&mut Engine)) -> Outcome {
    let before = reuses(engine, view);
    forced_reuse::take_outcomes();
    HOLD_SCRIPT_FLUSH.with(|h| h.set(true));
    let ran = engine.execute_script(view, WRITE_READ);
    HOLD_SCRIPT_FLUSH.with(|h| h.set(false));
    ran.expect("script");
    between(engine);
    engine.flush_script_dom_writes(view, None).expect("flush");
    outcome_since(engine, view, before)
}

/// A test's own write to the view's layout state, as no script can make it: the stamp field is
/// what refuses the tree, not a cause.
fn lay(engine: &Engine, view: EngineViewId) -> &layout_ctx::ViewLayout {
    &engine.views.get(&view).unwrap().lay
}

const HIT: Outcome = (1, "hit");

fn width(engine: &mut Engine, view: EngineViewId, id: &str) -> f64 {
    number(engine, view, &format!("document.getElementById('{id}').getBoundingClientRect().width"))
}

#[test]
fn a_write_then_a_forced_read_then_the_frame_build_the_document_once() {
    let (mut engine, view) = engine_with(PAGE);
    force_on_for_this_thread(true);
    // What one build of this document restyles: a task that writes and does not read.
    let write_only = counted(
        &mut engine,
        view,
        "var r = document.documentElement; r.classList.toggle('alt');\
         r.style.cursor = r.classList.contains('alt') ? 'default' : '';",
    );
    let write_read = counted(&mut engine, view, WRITE_READ);
    force_on_for_this_thread(false);
    assert_eq!(write_only.layout_passes, 1, "{write_only:?}");
    assert!(write_only.elements_restyled >= 40, "the whole document: {write_only:?}");
    assert_eq!(
        (write_read.layout_passes, write_read.elements_restyled),
        (1, write_only.elements_restyled),
        "the read's layout is the frame's: {write_read:?}"
    );
    assert_eq!(write_read.display_lists, 1, "{write_read:?}");
    // What is painted is the document as written: the second toggle took `alt` off again.
    assert_eq!(
        number(&mut engine, view, "document.documentElement.classList.contains('alt') ? 1 : 0"),
        0.0
    );
    let row_color = engine
        .execute_script(view, "getComputedStyle(document.querySelector('.row')).color")
        .unwrap();
    assert!(row_color.contains("rgb(0, 0, 0)"), "{row_color}");
}

#[test]
fn the_same_task_reuses_the_forced_tree_with_nothing_changed() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    assert_eq!(held(&mut engine, view, |_| {}), HIT, "a flush after the task changes nothing");
}

#[test]
fn verify_finds_the_forced_tree_the_same_as_a_full_build() {
    let (mut engine, view) = engine_with(PAGE);
    forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::Verify));
    let before = forced_reuse::differences();
    for write in [
        "document.documentElement.classList.toggle('alt');",
        "document.getElementById('list').appendChild(document.createElement('div')).className = 'row';",
        "document.querySelector('.row').textContent = 'longer text in the first row';",
        "document.getElementById('list').lastChild.remove();",
    ] {
        engine
            .execute_script(view, &format!("{write} window.__h = document.body.offsetHeight;"))
            .expect("script");
    }
    forced_reuse::set_mode_for_test(None);
    assert_eq!(forced_reuse::differences(), before);
    assert_eq!(reuses(&engine, view), 0, "verify paints the full build");
}

// One test per source the forced build reads: changed after the read, the frame builds.

#[test]
fn a_dom_write_after_the_read_is_built() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    assert_eq!(task(&mut engine, view, "document.getElementById('t').style.width = '50px';"), (0, "miss:dom_written"));
    assert_eq!(width(&mut engine, view, "t"), 50.0);
}

#[test]
fn a_cssom_rule_inserted_after_the_read_is_built() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    let insert = "var sh = document.getElementById('s').sheet; sh.insertRule('#t { width: 51px }', sh.cssRules.length);";
    assert_eq!(task(&mut engine, view, insert), (0, "miss:dom_written"));
    assert_eq!(width(&mut engine, view, "t"), 51.0);
}

#[test]
fn adopted_style_sheets_set_after_the_read_are_built() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    let adopt = "var a = new CSSStyleSheet(); a.replaceSync('#t { width: 52px }'); document.adoptedStyleSheets = [a];";
    assert_eq!(task(&mut engine, view, adopt), (0, "miss:dom_written"));
    assert_eq!(width(&mut engine, view, "t"), 52.0);
}

#[test]
fn a_resize_after_the_read_is_built_with_its_media_queries() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let resized = held(&mut engine, view, |engine| {
        engine
            .resize_view(view, Bounds { x: 0, y: 0, width: 300, height: 300 })
            .expect("resize");
    });
    // The resize's own relayout comes first and is not a script's.
    assert_eq!(resized, (0, "miss:cause"));
    assert_eq!(width(&mut engine, view, "t"), 53.0, "the (max-width: 350px) rule");
}

#[test]
fn web_fonts_installed_after_the_read_are_built() {
    const AHEM: &[u8] = include_bytes!("../../../rustkit-text/tests/fixtures/Ahem.ttf");
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let fonts = held(&mut engine, view, |_| {
        let face = rustkit_layout::webfonts::WebFontFace {
            family: "ReuseFace".into(),
            weight: 400,
            italic: false,
            data: std::sync::Arc::new(AHEM.to_vec()),
            unicode_range: Vec::new(),
        };
        rustkit_layout::webfonts::install("forced-reuse-test", &[face]);
    });
    assert_eq!(fonts, (0, "miss:fonts"));
}

#[test]
fn an_image_that_arrives_after_the_read_is_built() {
    /// A 1x1 PNG.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00,
        0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0x60, 0xf8, 0x5f, 0x0f, 0x00, 0x02, 0x87, 0x01, 0x80,
        0xeb, 0x47, 0xba, 0x92, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let images = held(&mut engine, view, |engine| {
        let url = Url::parse("http://forced-reuse.invalid/dot.png").unwrap();
        engine
            .lctx
            .image_manager
            .insert_fetched(&url, Some("image/png"), PNG)
            .expect("a 1x1 png decodes");
    });
    assert_eq!(images, (0, "miss:images"));
}

#[test]
fn a_transition_the_forced_build_started_is_built() {
    let (mut engine, view) = engine_with(PAGE);
    engine.execute_script(view, "document.getElementById('t').className = 'tr';").unwrap();
    assert_eq!(task(&mut engine, view, ""), HIT, "a transition rule with nothing to run");
    let start = "document.getElementById('t').style.width = '60px'; window.__h = document.body.offsetHeight;";
    assert_eq!(run(&mut engine, view, start), (0, "miss:animations_running"));
}

#[test]
fn a_css_animation_waiting_out_its_delay_is_built() {
    // It starts on the clock alone, which may move between the read and the frame. One in its
    // delay is running for the animation state.
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    engine.execute_script(view, "document.getElementById('t').className = 'an';").unwrap();
    assert_eq!(task(&mut engine, view, ""), (0, "miss:animations_running"));
}

#[test]
fn a_script_animation_started_after_the_read_is_built() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    let animate = "document.getElementById('t').animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1000 });";
    assert_eq!(task(&mut engine, view, animate), (0, "miss:script_animation"));
}

#[test]
fn a_hover_after_the_read_is_built() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    // #t is the 100x10 box under the 10px sticky bar.
    let hovered = held(&mut engine, view, |engine| engine.mouse_move_at_point(view, 20.0, 15.0));
    assert_eq!(hovered, (0, "miss:pointer_restyle"));
    assert_eq!(width(&mut engine, view, "t"), 54.0, "#t:hover");
}

#[test]
fn a_hover_chain_moved_with_no_pointer_restyle_is_built() {
    // The stamp's own `hover` field, with no pointer event to refuse the tree first.
    let (mut engine, view) = engine_with(PAGE);
    engine.mouse_move_at_point(view, 20.0, 15.0);
    let over_t = lay(&engine, view).hover_chain.borrow().clone();
    engine.mouse_move_at_point(view, 390.0, 290.0);
    assert_eq!(width(&mut engine, view, "t"), 100.0, "#t not hovered");
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let hovered = held(&mut engine, view, |engine| *lay(engine, view).hover_chain.borrow_mut() = over_t);
    assert_eq!(hovered, (0, "miss:hover"));
    assert_eq!(width(&mut engine, view, "t"), 54.0, "#t:hover");
}

#[test]
fn a_focus_moved_after_the_read_is_built() {
    let (mut engine, view) = engine_with(PAGE);
    // The border box: 100px of content and the control's own padding and border.
    let unfocused = width(&mut engine, view, "f");
    assert_eq!(task(&mut engine, view, ""), HIT);
    // Script's focus reaches the view after the task: the task's relayout paints the tree built
    // before it (what a build then would build), and the focus's own relayout builds.
    let relayouts = engine.relayout_stats(view).unwrap().relayouts;
    assert_eq!(task(&mut engine, view, "document.getElementById('f').focus();"), HIT);
    assert_eq!(width(&mut engine, view, "f"), unfocused - 45.0, "#f:focus, 55px of content");
    assert!(
        engine.relayout_stats(view).unwrap().relayouts >= relayouts + 2,
        "the task's relayout, then the focus's own"
    );
}

#[test]
fn a_focus_state_moved_with_no_focus_relayout_is_built() {
    // The stamp's own focus fields, with no focus relayout in between.
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let moved = held(&mut engine, view, |engine| {
        let lay = lay(engine, view);
        lay.focus_visible.set(!lay.focus_visible.get());
    });
    assert_eq!(moved, (0, "miss:focus"));
}

#[test]
fn a_window_scroll_after_the_read_is_built_with_the_sticky_bar_in_place() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    assert_eq!(task(&mut engine, view, "window.scrollTo(0, 100);"), (0, "miss:scrolled"));
    assert_eq!(
        number(&mut engine, view, "document.getElementById('stick').getBoundingClientRect().top"),
        0.0,
        "sticky at the top of the scrolled viewport"
    );
}

#[test]
fn an_element_scroll_after_the_read_is_built() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(task(&mut engine, view, ""), HIT);
    // A scroll in the task is refused by the task first (sticky boxes are placed again).
    assert_eq!(task(&mut engine, view, "document.getElementById('box').scrollTop = 30;"), (0, "miss:scrolled"));
}

#[test]
fn element_scroll_offsets_moved_with_no_scroll_in_the_task_are_built() {
    // The stamp's own `element_scrolls` field.
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let scrolled = held(&mut engine, view, |engine| lay(engine, view).element_scrolls.borrow_mut().generation += 1);
    assert_eq!(scrolled, (0, "miss:element_scroll"));
}

#[test]
fn media_sizes_changed_after_the_read_are_built() {
    // A video's size is stamped itself, whatever cause its writer's relayout has.
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let sized = held(&mut engine, view, |engine| {
        lay(engine, view).media_sizes.borrow_mut().insert(1, (16, 9, "video".into()));
    });
    assert_eq!(sized, (0, "miss:media_sizes"));
}

#[test]
fn container_sizes_changed_after_the_read_are_built() {
    let (mut engine, view) = engine_with(PAGE);
    assert_eq!(held(&mut engine, view, |_| {}), HIT);
    let measured = held(&mut engine, view, |engine| {
        lay(engine, view).container_sizes.borrow_mut().insert(1, (10.0, 10.0));
    });
    assert_eq!(measured, (0, "miss:containers"));
}

#[test]
fn a_forced_build_stopped_unsettled_at_the_container_pass_cap_is_built_again() {
    // Four nested containers, each sized by its own container's answer: a width on the outer one
    // takes more passes than one build has (`LayoutCtx::lay_out_document`). The forced build
    // stops with #c measured and #d not, and stores #c's size; a build after it goes on from
    // there, and the one after the read must too.
    let page = "<!doctype html><html><head><style>body { margin: 0 }\
        .c { container-type: inline-size } #a, #b, #c, #d { width: 100px } #e { width: 10px; height: 10px }\
        @container (min-width: 300px) { #b, #c, #d { width: 300px } #e { width: 77px } }\
        </style></head><body><div id=a class=c><div id=b class=c><div id=c class=c><div id=d class=c>\
        <div id=e></div></div></div></div></div></body></html>";
    let (mut engine, view) = engine_with(page);
    assert_eq!(width(&mut engine, view, "e"), 10.0);
    assert_eq!(task(&mut engine, view, ""), HIT, "nothing moves a container");
    let unsettled = lay(&engine, view).container_unsettled.get();
    let widen = "document.getElementById('a').style.width = '400px'; window.__h = document.body.offsetHeight;";
    assert_eq!(run(&mut engine, view, widen), (0, "miss:containers_unsettled"));
    assert!(lay(&engine, view).container_unsettled.get() > unsettled, "the forced build hit the cap");
    assert_eq!(width(&mut engine, view, "d"), 300.0);
    assert_eq!(width(&mut engine, view, "e"), 77.0);
}

#[test]
fn a_write_to_a_frames_document_after_the_read_is_built() {
    use crate::script_net_tests::serve_routes;
    let page = "<!doctype html><html><head><style>body { margin: 0 } .alt p { color: red }</style></head>\
        <body><p>parent</p><iframe id=fr src=/child.html></iframe></body></html>";
    let server = serve_routes(vec![
        ("/", "text/html", page.to_string()),
        ("/child.html", "text/html", "<!doctype html><body><div id=c>child</div></body>".to_string()),
    ]);
    default_modes();
    let config = EngineConfig { nested_contexts: true, post_load_requests_live: true, ..EngineConfig::default() };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let loaded = "(function () { var d = document.getElementById('fr').contentDocument;\
        return d && d.getElementById('c') ? 1 : 0; })()";
    let started = std::time::Instant::now();
    while number(&mut engine, view, loaded) != 1.0 {
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "the frame never loaded");
        std::thread::sleep(std::time::Duration::from_millis(20));
        rt.block_on(engine.pump_live(view, 20));
    }
    assert_eq!(task(&mut engine, view, ""), HIT, "the same task with the frame left alone");
    let child_write = "document.getElementById('fr').contentDocument.getElementById('c').textContent = 'written';";
    assert_eq!(task(&mut engine, view, child_write), (0, "miss:dom_written"));
}

#[test]
fn a_custom_element_defined_after_the_read_is_built() {
    // `:defined` is document state outside the tree (#1644 R1): a define after the read must not
    // leave the `:not(:defined)` rule painted.
    let page = "<!doctype html><html><head><style>body { margin: 0 }\
        x-a { display: block; width: 70px; height: 10px } x-a:not(:defined) { display: none }\
        </style></head><body><x-a id=x></x-a><p>text</p></body></html>";
    let (mut engine, view) = engine_with(page);
    assert_eq!(width(&mut engine, view, "x"), 0.0, "undefined: not displayed");
    assert_eq!(task(&mut engine, view, ""), HIT);
    let define = "customElements.define('x-a', class extends HTMLElement {});";
    assert_eq!(task(&mut engine, view, define), (0, "miss:dom_written"));
    assert_eq!(width(&mut engine, view, "x"), 70.0, "defined: displayed");
}

#[test]
fn a_forced_layout_stopped_with_styled_scrollbars_still_appearing_is_built_again() {
    // Five nested `overflow: auto` boxes with 10px styled bars. Each bar that appears narrows the
    // box inside by 10px, which wraps its two inline blocks onto a second line, so it overflows
    // and its bar appears in turn. The layout's overflow passes stop after four rounds (#1644 R1), with
    // #l3's bar marked and nothing laid out with it: #l4's blocks still on one line.
    let page = "<!doctype html><html><head><style>body { margin: 0 }\
        .s { overflow: auto; font-size: 0; line-height: 0 } .s::-webkit-scrollbar { width: 10px }\
        .f { display: inline-block; vertical-align: top; height: 10px }\
        #l0 { width: 400px; height: 50px } #l1 { height: 40px } #l2 { height: 30px } #l3 { height: 20px }\
        #l4 { height: 10px } #l1 > .f { width: 196px } #l2 > .f { width: 191px } #l3 > .f { width: 186px }\
        #l4 > .f { width: 181px }\
        </style></head><body><div id=l0 class=s><div id=l1 class=s><div class=f></div><div class=f></div>\
        <div id=l2 class=s><div class=f></div><div class=f></div><div id=l3 class=s><div class=f></div>\
        <div class=f></div><div id=l4 class=s><div class=f></div><div class=f id=last></div></div></div></div></div>\
        <div id=grow></div></div></body></html>";
    let (mut engine, view) = engine_with(page);
    let last_top = "document.getElementById('last').getBoundingClientRect().top - \
        document.getElementById('l4').getBoundingClientRect().top";
    assert_eq!(number(&mut engine, view, last_top), 0.0, "no bars: one row");
    assert_eq!(task(&mut engine, view, ""), HIT, "nothing overflows");
    let grow = "document.getElementById('grow').style.height = '20px'; window.__h = document.body.offsetHeight;";
    assert_eq!(run(&mut engine, view, grow), (0, "miss:scrollbars_unsettled"));
    assert_eq!(number(&mut engine, view, last_top), 10.0, "#l3's bar wraps #l4's blocks");
}

/// Census2x appends an SVG, reads geometry, then needs style from a path with no
/// box. The style read must see the forced layout's new ancestor styles too.
#[test]
fn svg_style_after_append_does_not_build_the_page_twice() {
    let page = format!(
        "<!doctype html><style>.new {{color:green}} .later {{color:blue}}</style>{}<div id=t></div>",
        "<p>x</p>".repeat(50)
    );
    for (intervening, expected) in [("", "rgb(0, 128, 0)"), ("t.className = 'later';", "rgb(0, 0, 255)")] {
        let (mut engine, view) = engine_with(&page);
        let before = built_elements_for_test();
        let script = format!(
            "var t = document.getElementById('t'); t.className = 'new';
             var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
             var path = document.createElementNS(svg.namespaceURI, 'path');
             svg.appendChild(path); t.appendChild(svg);
             document.body.offsetHeight;
             {intervening}
             getComputedStyle(path).color + ' / ' + getComputedStyle(t).color"
        );
        let got = engine.execute_script(view, &script).expect("read");
        assert_eq!(got, format!("String(\"{expected} / {expected}\")"));
        let built = built_elements_for_test() - before;
        if intervening.is_empty() {
            assert_eq!(reuses(&engine, view), 1);
            assert!((50..75).contains(&built), "one layout and a local SVG restyle, built {built}");
        } else {
            assert_eq!(reuses(&engine, view), 0);
        }
    }
}

fn theme_page(extra: &str) -> (Engine, EngineViewId) {
    let page = format!(
        "<!doctype html><style>body{{color:black}} .night .hot{{color:red}} \
         .local .deep{{color:blue}} .fixed{{color:green}} {extra}</style>\
         <main><div class='local'><div><div class='other deep' id=local>local</div></div></div>\
         <div class='hot'><span id=inherit><b>red</b></span><div class=fixed id=fixed>{}</div></div>\
         <div><span class=hot>red</span><span>black</span></div></main>",
        "<span>green </span>".repeat(1100)
    );
    engine_with(&page)
}

const THEME: &str = "document.documentElement.className='night'; document.body.offsetHeight";

#[test]
fn root_theme_reuses_styles_after_inheritance_stops_and_preserves_the_next_build() {
    let (mut engine, view) = theme_page("");
    let before = cascades_for_test();
    let passes = lay(&engine, view).layout_passes.get();
    let skipped = engine.views[&view].relayout_stats.layouts_skipped;
    engine.execute_script(view, THEME).unwrap();
    assert_eq!(lay(&engine, view).layout_passes.get(), passes);
    assert_eq!(engine.views[&view].relayout_stats.layouts_skipped, skipped + 1);
    let cascades = cascades_for_test() - before;
    assert!(cascades < 30, "the 1100 green spans need no cascade, got {cascades}");
    let colours = engine.execute_script(view,
        "['local','inherit','fixed'].map(id=>getComputedStyle(document.getElementById(id)).color).join()").unwrap();
    assert_eq!(colours, "String(\"rgb(0, 0, 255),rgb(255, 0, 0),rgb(0, 128, 0)\")");
    let v = &engine.views[&view];
    let saved = v.lay.script_unlaid.borrow().clone().expect("saved build");
    let full = engine.build_layout_for_view(view, v.document.as_ref().unwrap(), &v.external_stylesheets);
    assert_eq!(first_box_difference(&saved, &full, &mut Vec::new()), None);
    assert!(v.lay.forced_splice_stamp.borrow().is_some());
}

#[test]
fn root_theme_geometry_changes_still_run_layout() {
    // Deliberately misclassify the rule to exercise the box comparison.
    crate::restyle_invalidation::trust_paint_classes_for_test(true);
    let (mut engine, view) = theme_page(".night .fixed {width:123px}");
    let before = lay(&engine, view).layout_passes.get();
    engine.execute_script(view, "document.documentElement.className='night'").unwrap();
    crate::restyle_invalidation::trust_paint_classes_for_test(false);
    assert!(lay(&engine, view).layout_passes.get() > before);
    assert_eq!(width(&mut engine, view, "fixed"), 123.0);
}

#[test]
fn root_theme_rejects_a_second_write_outside_the_script_log() {
    let (mut engine, view) = theme_page("");
    let doc = engine.views[&view].document.as_ref().unwrap();
    doc.root().set_adopted_styles(vec!["#fixed {width:87px}".into()]);
    let before = cascades_for_test();
    engine.execute_script(view, THEME).unwrap();
    assert!(cascades_for_test() - before > 1100);
    assert_eq!(width(&mut engine, view, "fixed"), 87.0);
}

#[test]
fn root_theme_preserves_sibling_and_direct_child_matches() {
    let (mut engine, view) = theme_page(".hot + span {width:71px} .fixed > span {color:purple}");
    assert!(lay(&engine, view).root_styles.borrow().is_none());
    engine.execute_script(view, THEME).unwrap();
    let colour = engine.execute_script(view,
        "getComputedStyle(document.getElementById('fixed').firstChild).color").unwrap();
    assert_eq!(colour, "String(\"rgb(128, 0, 128)\")");
}

fn large_forced_page() -> (Engine, EngineViewId) {
    let page = format!(
        "<!doctype html><style>#rows > p:first-child {{ width: 73px }}</style>\
         <div style='display:contents'><p>before</p></div>\
         <div id=rows><p id=first>gone</p><p id=next>next</p></div>\
         <div id=edit>{}</div><div id=tail></div>",
        "<span>old </span>".repeat(1100)
    );
    let (mut engine, view) = engine_with(&page);
    assert_eq!(run(&mut engine, view,
        "document.getElementById('tail').appendChild(document.createElement('div')); document.body.offsetHeight"
    ), HIT);
    assert!(lay(&engine, view).forced_splice_stamp.borrow().is_some());
    (engine, view)
}

#[test]
fn repeated_inline_width_reads_rebuild_only_the_measured_block() {
    let page = format!("<!doctype html><div id=t style='height:20px'>text</div><main>{}</main>",
        "<span>unchanged </span>".repeat(1100));
    let (mut engine, view) = engine_with(&page);
    // Continue past the eight-frame idle limit of the script paint cache.
    for px in 100..117 {
        let before = built_elements_for_test();
        let visits = rustkit_layout::incremental::layout_visits();
        let got = number(&mut engine, view, &format!(
            "(document.getElementById('t').style.width='{px}px', document.getElementById('t').offsetWidth)"));
        assert_eq!(got, px as f64);
        let built = built_elements_for_test() - before;
        if px == 100 {
            assert!(lay(&engine, view).forced_splice_stamp.borrow().is_none());
        } else if px > 101 {
            assert!(built < 10, "restyled {built} elements for width {px}, splice {:?}", splices_for_test());
            let visited = rustkit_layout::incremental::layout_visits() - visits;
            assert!(visited < 10, "laid out {visited} boxes for width {px}");
            assert_eq!(engine.relayout_stats(view).unwrap().block_resizes, px - 101);
        }
    }
    // A non-size style change on that same node still takes the full path.
    let before = built_elements_for_test();
    engine.execute_script(view, "var t=document.getElementById('t'); t.style.paddingLeft='12px'; t.offsetWidth").unwrap();
    assert!(built_elements_for_test() - before > 1100);
    assert_eq!(number(&mut engine, view, "t.offsetWidth"), 128.0);
}

#[test]
fn blank_block_resizes_keep_the_list_but_update_hits_and_visible_boxes_repaint() {
    for (css, blank) in [("", true), ("background:red", false), ("border:2px solid blue", false)] {
        let page = format!("<!doctype html><style>body{{margin:0}}</style>\
            <div id=t style='height:25px;{css}'></div><main>{}</main>", "<span>x </span>".repeat(1100));
        let (mut engine, view) = engine_with(&page);
        for px in [100, 110] {
            run(&mut engine, view, &format!("var t=document.getElementById('t');t.style.width='{px}px';t.offsetWidth"));
        }
        let previous = engine.views[&view].display_list.clone().unwrap();
        assert_eq!(run(&mut engine, view, "t.style.width='200px';t.offsetWidth"), HIT);
        assert_eq!(lay(&engine, view).block_resizes.get(), 1);
        let doc = &engine.views[&view];
        let list = doc.display_list.as_ref().unwrap();
        assert_eq!(Arc::ptr_eq(list, &previous), blank, "{css}");
        assert_eq!(list.commands, DisplayList::build(doc.layout.as_deref().unwrap()).commands);
        assert_eq!(number(&mut engine, view, "Number(document.elementFromPoint(150, 10) === t)"), 1.0);
    }
}

#[test]
fn localized_reads_verify_against_full_layout_and_recheck_later_writes() {
    let page = format!("<!doctype html><style>body{{margin:0}}#t{{height:25px;background:green}}</style>\
         <div id=t></div><div id=sibling style='height:10px'></div><main>{}</main>",
        "<span>rest </span>".repeat(1100));
    let (mut engine, view) = engine_with(&page);
    for px in [90, 100] {
        run(&mut engine, view, &format!("var t=document.getElementById('t');t.style.width='{px}px';t.offsetWidth"));
    }
    forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::Verify));
    let result = run(&mut engine, view,
        "t.style.width='150px'; var first=t.offsetWidth; var hit=document.elementFromPoint(125,10)===t;\
         t.style.width='120px'; var second=t.getBoundingClientRect().width");
    forced_reuse::set_mode_for_test(None);
    assert_eq!(result, (0, "verify:same"));
    assert_eq!(lay(&engine, view).block_resizes.get(), 2);
    assert_eq!(number(&mut engine, view, "first"), 150.0);
    assert_eq!(number(&mut engine, view, "Number(hit)"), 1.0);
    assert_eq!(number(&mut engine, view, "second"), 120.0);
    assert_eq!(width(&mut engine, view, "t"), 120.0);
    // A height edit moves the next sibling, so the full layout must run.
    let visits = rustkit_layout::incremental::layout_visits();
    assert_eq!(number(&mut engine, view, "(t.style.height='55px',document.getElementById('sibling').getBoundingClientRect().top)"), 55.0);
    assert!(rustkit_layout::incremental::layout_visits() - visits > 1000);
    assert_eq!(lay(&engine, view).block_resizes.get(), 2);
}

const TEXT_BATCH: &str = "var spans = document.getElementById('edit').children;
    for (var i = 0; i < 10; i++) spans[i].firstChild.data = 'longer text ';
    document.body.offsetHeight";

#[test]
fn a_large_forced_tree_serves_later_text_edits_and_a_removal() {
    let (mut engine, view) = large_forced_page();
    let before = built_elements_for_test();
    assert_eq!(run(&mut engine, view, TEXT_BATCH), HIT);
    let built = built_elements_for_test() - before;
    assert!((10..30).contains(&built), "text parents and their ancestors: {built}");
    let before = built_elements_for_test();
    assert_eq!(run(&mut engine, view, "document.getElementById('first').remove(); document.body.offsetHeight"), HIT);
    let built = built_elements_for_test() - before;
    assert!(built < 20, "removal in the rows subtree: {built}");
    assert_eq!(width(&mut engine, view, "next"), 73.0);
    assert!(lay(&engine, view).forced_splice_stamp.borrow().is_none());
}

#[test]
fn forced_subtrees_match_a_full_layout_including_wrapping_and_structural_selectors() {
    for edit in [TEXT_BATCH, "document.getElementById('first').remove(); document.body.offsetHeight"] {
        let (mut engine, view) = large_forced_page();
        let before = splices_for_test().0;
        forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::Verify));
        let outcome = run(&mut engine, view, edit);
        forced_reuse::set_mode_for_test(None);
        assert_eq!(splices_for_test().0, before + 1);
        assert_eq!(outcome, (0, "verify:same"));
    }
}

#[test]
fn an_extra_dom_write_denies_a_forced_subtree_build() {
    let (mut engine, view) = large_forced_page();
    // Outside the bindings' mutation log. A log-only check would miss it.
    let doc = engine.views[&view].document.clone().unwrap();
    doc.root().set_adopted_styles(vec!["#next { width: 92px }".into()]);
    let before = built_elements_for_test();
    run(&mut engine, view, TEXT_BATCH);
    assert!(built_elements_for_test() - before > 1000);
    assert_eq!(width(&mut engine, view, "next"), 92.0);
}

/// As on the elements workload, the first paint-only root class change
/// leaves a pre-layout tree. The last block contains a large existing subtree.
fn append_page(css: &str, after: &str) -> (Engine, EngineViewId) {
    let page = format!(
        "<!doctype html><style>.alt .row {{color:green}} {css}</style>\
         <main id=target><section id=prefix class=row><div style='display:contents'>{}</div></section></main>{after}",
        "<span>x</span>".repeat(1100)
    );
    let (mut engine, view) = engine_with(&page);
    engine.execute_script(view, "document.documentElement.className = 'alt'; document.body.offsetHeight").unwrap();
    assert!(lay(&engine, view).forced_splice_stamp.borrow().is_some());
    (engine, view)
}

const APPEND_FRAGMENT: &str = "
    var target = document.getElementById('target');
    var part = document.createDocumentFragment(), item = document.createElement('span');
    item.className = 'row';
    item.appendChild(document.createTextNode('new'));
    part.appendChild(item); target.appendChild(part);
    document.body.offsetHeight";

#[test]
fn appending_a_fragment_after_a_large_block_builds_only_the_new_branch() {
    let (mut engine, view) = append_page("", "");
    let before = built_elements_for_test();
    assert_eq!(run(&mut engine, view, APPEND_FRAGMENT), HIT);
    let built = built_elements_for_test() - before;
    assert!((1..10).contains(&built), "append visited {built} elements");
    let colour = engine.execute_script(view, "getComputedStyle(item).color").unwrap();
    assert_eq!(colour, "String(\"rgb(0, 128, 0)\")");
}

#[test]
fn append_numbering_includes_boxes_dropped_before_the_new_branch() {
    let (mut engine, view) = append_page("", "");
    let before = splices_for_test().0;
    forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::Verify));
    let outcome = run(&mut engine, view, APPEND_FRAGMENT);
    forced_reuse::set_mode_for_test(None);
    assert_eq!(splices_for_test().0, before + 1);
    assert_eq!(outcome, (0, "verify:same"));
}

#[test]
fn append_rebuilds_when_the_prefix_or_later_boxes_can_change() {
    for (css, after, script) in [
        ("#prefix:last-child { width: 40px }", "", APPEND_FRAGMENT),
        ("main:has(.row) { width: 100px }", "", APPEND_FRAGMENT),
        ("", "<p>later</p>", APPEND_FRAGMENT),
        ("", "", "document.getElementById('prefix').style.width='72px';\
                   document.getElementById('target').appendChild(document.createElement('p')); document.body.offsetHeight"),
        ("", "", "var section = document.createElement('section'); section.textContent = 'two';\
                   document.getElementById('target').appendChild(section); document.body.offsetHeight"),
    ] {
        let (mut engine, view) = append_page(css, after);
        let before = built_elements_for_test();
        run(&mut engine, view, script);
        assert!(built_elements_for_test() - before > 1000, "{css} {after} {script}");
    }
}
