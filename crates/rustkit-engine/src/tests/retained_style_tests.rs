//! TREE-REUSE (a): a view keeps each element's style from one build to the next across script
//! writes, and a build replays the style of every element the writes did not reach
//! (`docs/design/INCREMENTAL_RESTYLE.md` §3.3 item 1, PR 2).
//!
//! Step 0 (`hidden_tiles_build_tests`): on MotionMark Multiply's shape a full build costs ~11 us
//! per tile, hidden or shown, because every tile's own cascade runs (its inline style is unique,
//! so no two tiles share a style). The stage shows and hides tiles by writing `display`, which is
//! not a paint-only write, so each such frame builds the whole stage.
//!
//! A replayed style must be the style a full cascade gives: every test here runs the same writes
//! with retained styles on and off and compares the display lists and the computed styles of every
//! element, hidden ones included, after every frame.

use super::*;
use crate::script_net_tests::serve_routes;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn load(page: &str) -> (Engine, EngineViewId, crate::script_net_tests::Server) {
    let server = serve_routes(vec![("/", "text/html", page.to_string())]);
    // Frame stamps on the frame grid, as parity-capture takes them: no real time reaches the
    // document timeline, so two runs of a page sample a running animation at the same times and
    // their display lists can be compared frame by frame (#1231).
    let config = EngineConfig {
        grid_frame_stamps: true,
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    rt().block_on(engine.load_url(view, url)).expect("load_url");
    // The page's writes start now (`page`): the load runs as many frames as its time allows.
    engine
        .execute_script(view, "window.WRITES = true")
        .expect("start the writes");
    (engine, view, server)
}

fn frame(engine: &mut Engine, view: EngineViewId) {
    rt().block_on(engine.pump_live(view, 17));
}

/// `body` with an animation-frame loop that runs `write` (with `n` the frame number) each frame
/// from the first frame after the load (`load` sets `window.WRITES`) until `window.STOP`. The load
/// runs as many frames as its time allows, so a loop that counted them would start each run at
/// another point of its writes.
fn page(style: &str, body: &str, write: &str) -> String {
    format!(
        "<!doctype html><style>body{{margin:0;font:14px sans-serif}}{style}</style>{body}\
         <script>var n = 0; requestAnimationFrame(function f() {{ if (window.WRITES) {{ n++; if (!window.STOP) {{ {write} }} }} requestAnimationFrame(f); }});</script>"
    )
}

/// Multiply's shape: `tiles` tiles, each with its own inline position and colour, the first
/// `shown` visible and the rest `display: none`.
fn tiles(tiles: usize, shown: usize, write: &str) -> String {
    let mut body = String::from("<div id=stage>");
    for i in 0..tiles {
        body.push_str(&format!(
            "<div class=tile id=t{i} style=\"left:{}px;top:{}px;background-color:hsl({},80%,50%){}\"></div>",
            (i % 40) * 20,
            (i / 40 % 30) * 20,
            i % 360,
            if i < shown { "" } else { ";display:none" }
        ));
    }
    body.push_str("</div>");
    page(
        "#stage{position:relative;width:800px;height:600px;overflow:hidden}\
         .tile{position:absolute;width:18px;height:18px;border-radius:4px}",
        &body,
        write,
    )
}

/// The stage's tune: each frame shows one more tile and hides the oldest shown one, and moves a
/// shown tile (a geometry write, so no frame takes the paint-only path).
const TUNE: &str = "var N = document.querySelectorAll('.tile').length; \
                    var a = document.getElementById('t' + (10 + n) % N), b = document.getElementById('t' + n % N), \
                    c = document.getElementById('t' + (n + 5) % N); \
                    a.style.display = ''; b.style.display = 'none'; c.style.left = (n * 3 % 700) + 'px';";

/// Every element's computed style (a few properties of each kind), as script reads it.
/// Every element's computed style, outside svg content (`svg *`) or inside it (`SVG`): svg content
/// has no boxes and is styled for script on its first read (SVG-CHILD-COMPUTED-STYLE), a build of
/// its own, so it is read after the rest, which a clean document answers without one.
const DUMP: &str = "(function () { var out = []; var all = document.querySelectorAll('*'); \
    for (var i = 0; i < all.length; i++) { if (all[i].closest('svg *') !== null !== SVG) continue; \
    var s = getComputedStyle(all[i]); \
    out.push([all[i].tagName, all[i].id, s.display, s.color, s.fontSize, s.left, s.marginTop, \
    s.backgroundColor, s.width].join('|')); } return out.join('\\n'); })()";

/// What one run of a page shows: the display list after each frame, every element's computed
/// style at the end, and the element cascades and element builds the frames ran.
struct Run {
    lists: Vec<String>,
    styles: String,
    cascades: usize,
    built: usize,
    /// Builds spliced into the kept box tree, and why the last that could did not.
    splices: (usize, String),
}

/// [`Run`] of `frames` frames with retained styles `mode`. The page writes in its first
/// `frames - 2` frames only (`window.STOP`), so the last frame's relayout takes the last writes and
/// script reads the styles of a clean document: a read between frames would force a build of its
/// own, which retained styles do not serve.
///
/// FORCED-LAYOUT-REUSE is off in every arm: with retained styles off it would paint a task's
/// forced tree instead of building again (`forced_reuse`), so the off arm would no longer be the
/// full cascade per build that the retained arms are measured against (on a page that writes then
/// reads it halves the off arm's cascades). The retained arms keep no forced trees either way.
fn run(page: &str, frames: usize, mode: RetainedStyles) -> Run {
    set_retained_styles_for_test(Some(mode));
    forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::Off));
    let (mut engine, view, _server) = load(page);
    // The arms are compared frame by frame, so each must start from the same point of the page's
    // writes: none written during the load, whose frame count follows the machine's speed (300 idle,
    // 193 to 204 under load), and the first written in the first frame measured.
    assert_eq!(
        engine.execute_script(view, "String(n)").expect("n"),
        "String(\"0\")",
        "the page wrote during the load"
    );
    let (mut lists, mut cascades, mut built) = (Vec::new(), 0, 0);
    let spliced = splices_for_test().0;
    for i in 0..frames {
        if i == frames - 2 {
            engine
                .execute_script(view, "window.STOP = true")
                .expect("stop");
        }
        let (c, b) = (cascades_for_test(), built_elements_for_test());
        frame(&mut engine, view);
        cascades += cascades_for_test() - c;
        built += built_elements_for_test() - b;
        lists.push(format!(
            "{:?}",
            engine.views[&view]
                .display_list
                .as_ref()
                .expect("display list")
                .commands
        ));
    }
    let before = cascades_for_test();
    let html = engine.execute_script(view, &DUMP.replace("SVG", "false")).expect("dump");
    assert_eq!(
        cascades_for_test(),
        before,
        "the read of a clean document built nothing"
    );
    let svg = engine.execute_script(view, &DUMP.replace("SVG", "true")).expect("dump svg content");
    let styles = format!("{html:?}\n{svg:?}");
    set_retained_styles_for_test(None);
    forced_reuse::set_mode_for_test(None);
    let (now, miss) = splices_for_test();
    Run {
        lists,
        styles,
        cascades,
        built,
        splices: (now - spliced, miss),
    }
}

/// The three arms give the same display lists and computed styles, and the retained arms did their
/// work: the styles arm replayed styles and the kept-boxes arm spliced into its kept tree. (How many
/// elements each arm built is no measure: the arms need not relayout the same number of times.)
fn assert_same_as_a_full_cascade(name: &str, page: &str) {
    assert_same_as_a_full_build(name, page, Some(true))
}

/// [`assert_same_as_a_full_cascade`]; with `splices` `Some(false)` the kept-boxes arms must not
/// splice (their relayouts build in full: while animations run, a kept box would hold last frame's
/// values), and with `None` they may or may not (a transition that may have ended before the
/// frames measured). Either way boxes-verify must find no splice that differs from a full build.
fn assert_same_as_a_full_build(name: &str, page: &str, splices: Option<bool>) {
    let full = run(page, 8, RetainedStyles::Off);
    let styles = run(page, 8, RetainedStyles::On);
    let boxes = run(page, 8, RetainedStyles::Boxes);
    // The gate's arm: each splice is compared with a full build beside it.
    let mismatches = splice_mismatches_for_test();
    let checked = run(page, 8, RetainedStyles::BoxesVerify);
    let mismatches = splice_mismatches_for_test() - mismatches;
    assert_eq!(
        mismatches, 0,
        "{name}: splices boxes-verify found different from a full build"
    );
    assert!(
        splices.is_none_or(|splices| (checked.splices.0 > 0) == splices),
        "{name}: the boxes-verify run spliced {} builds (last miss {:?})",
        checked.splices.0,
        checked.splices.1
    );
    // Not vacuous: the retained runs replayed styles, and the kept-boxes run spliced.
    assert!(
        styles.cascades < full.cascades,
        "{name}: retained styles ran {} cascades, a full cascade {}",
        styles.cascades,
        full.cascades
    );
    assert!(
        splices.is_none_or(|splices| (boxes.splices.0 > 0) == splices),
        "{name}: the kept-boxes run spliced {} builds, expected {} (built {} elements; last miss {:?})",
        boxes.splices.0,
        match splices {
            Some(true) => "some",
            Some(false) => "none",
            None => "any",
        },
        boxes.built,
        boxes.splices.1
    );
    for (arm, got) in [
        ("retained styles", &styles),
        ("kept boxes", &boxes),
        ("boxes-verify", &checked),
    ] {
        for i in 0..full.lists.len() {
            assert!(
                got.lists[i] == full.lists[i],
                "{name}, {arm}, frame {i}: the display list differs from a full build's"
            );
        }
        assert!(
            got.styles == full.styles,
            "{name}, {arm}: computed styles differ from a full build's
  {arm}: {}
  full: {}",
            got.styles,
            full.styles
        );
    }
}

/// PR 3's red test: with the box tree kept too, the same tune frame builds the written tiles (and
/// the path down to them), not the stage's 1,000 tiles.
#[test]
fn a_tune_frame_with_kept_boxes_builds_the_written_tiles_alone() {
    set_retained_styles_for_test(Some(RetainedStyles::Boxes));
    let (mut engine, view, _server) = load(&tiles(1_000, 10, TUNE));
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    let mut per_frame = Vec::new();
    for _ in 0..5 {
        let before = built_elements_for_test();
        frame(&mut engine, view);
        per_frame.push(built_elements_for_test() - before);
    }
    set_retained_styles_for_test(None);
    assert!(
        per_frame.iter().all(|&b| b > 0 && b <= 20),
        "elements built per frame (3 tiles written of 1,000): {per_frame:?}"
    );
}

/// The red test: on Multiply's shape (1,000 tiles, 10 shown), a frame that shows a tile, hides
/// one and moves one cascades those tiles, not the stage (it cascaded all 1,000).
#[test]
fn a_frame_that_shows_and_hides_tiles_cascades_those_tiles_alone() {
    set_retained_styles_for_test(Some(RetainedStyles::On));
    let (mut engine, view, _server) = load(&tiles(1_000, 10, TUNE));
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    let mut per_frame = Vec::new();
    for _ in 0..5 {
        let before = cascades_for_test();
        frame(&mut engine, view);
        per_frame.push(cascades_for_test() - before);
    }
    set_retained_styles_for_test(None);
    assert!(
        per_frame.iter().all(|&c| c > 0 && c <= 20),
        "element cascades per frame (3 tiles written of 1,000): {per_frame:?}"
    );
}

#[test]
fn tiles_shown_hidden_and_moved_keep_a_full_cascades_styles() {
    assert_same_as_a_full_cascade("tiles", &tiles(200, 10, TUNE));
}

/// For a page whose animations run while it is measured. Since #1231 the animation clock is the
/// document timeline; with real-time frame stamps two runs of one page sample a running animation
/// at different times (two plain full runs gave colours one step apart). `load` puts the stamps on
/// the frame grid, so the runs are compared frame by frame ([`assert_same_as_a_full_build`]), and
/// the check is also made inside one run, which no clock can upset: `verify` cascades every element
/// afresh beside its replay, and no replay that would have served may differ. The run must have
/// animated: its frames' display lists differ from each other. The kept box tree is
/// checked the same way: `boxes-verify` compares each splice with a full build beside it, and no
/// splice may differ; `splices` is as in [`assert_same_as_a_full_build`].
fn assert_replays_match_a_fresh_cascade(name: &str, page: &str, splices: Option<bool>) {
    // On the frame grid (`load`) the runs are comparable too: every arm's display lists and styles
    // match a full build's, frame by frame (#1246 delta R1 follow-up).
    assert_same_as_a_full_build(name, page, splices);
    let before = retained_mismatches_for_test();
    let verified = run(page, 8, RetainedStyles::Verify);
    assert_eq!(
        retained_mismatches_for_test() - before,
        0,
        "{name}: replays that would have served differ from a fresh cascade"
    );
    assert!(
        verified.lists.windows(2).any(|w| w[0] != w[1]),
        "{name}: nothing animated in the frames measured"
    );
    let before = splice_mismatches_for_test();
    let checked = run(page, 8, RetainedStyles::BoxesVerify);
    assert_eq!(
        splice_mismatches_for_test() - before,
        0,
        "{name}: splices boxes-verify found different from a full build"
    );
    assert!(
        splices.is_none_or(|splices| (checked.splices.0 > 0) == splices),
        "{name}: the boxes-verify run spliced {} builds (last miss {:?})",
        checked.splices.0,
        checked.splices.1
    );
}

/// R1 item 1: a parent whose inherited colour is mid-transition re-cascades to the same end value
/// every frame. Its children inherit the interpolated colour, which moves each frame, so they must
/// not replay last frame's. Another element is written each frame, so every relayout is script's.
/// The class flips every 4 frames, so a transition (2 s) is always running, reversed mid-way.
#[test]
fn a_running_transition_on_an_inherited_property_reaches_the_children() {
    assert_replays_match_a_fresh_cascade("transition", &transition_page(), None);
}

/// The class flips every four frames, first at the fourth: the frames before it write only the
/// width, so the first measured frames can splice (a class flip from a full build starts a
/// transition, and a running transition is a full build).
fn transition_page() -> String {
    page(
        "#p{color:rgb(0,0,255);transition:color 2s linear} #p.on{color:rgb(255,0,0)} #w{width:10px}",
        "<div id=p><span id=s>x<em id=e>y</em></span></div><div id=w></div>",
        "document.getElementById('p').className = n % 8 >= 4 ? 'on' : ''; \
         document.getElementById('w').style.width = (10 + n % 50) + 'px';",
    )
}

/// #1257 delta R1: `boxes-verify` must see a splice that sweeps the animation state like a full
/// build. That bug (fixed in #1257) dropped the before-change style of every element the splice
/// did not visit, so the next class change started no transition; `boxes-verify` hid it, because
/// its comparison build visits every element inside the same `with_building`. With the fix undone
/// (`IGNORE_LAST_BUILD_PARTIAL`), the verify run must count splice differences.
#[test]
fn boxes_verify_counts_a_splice_that_sweeps_like_a_full_build() {
    crate::layout_ctx::IGNORE_LAST_BUILD_PARTIAL.with(|c| c.set(true));
    let before = splice_mismatches_for_test();
    let checked = run(&transition_page(), 8, RetainedStyles::BoxesVerify);
    let found = splice_mismatches_for_test() - before;
    crate::layout_ctx::IGNORE_LAST_BUILD_PARTIAL.with(|c| c.set(false));
    assert!(checked.splices.0 > 0, "the verify run spliced (last miss {:?})", checked.splices.1);
    assert!(found > 0, "boxes-verify found no difference in a splice that swept like a full build");
}

/// The same for an `@keyframes` animation of an inherited property on an ancestor.
#[test]
fn a_running_animation_on_an_inherited_property_reaches_the_children() {
    assert_replays_match_a_fresh_cascade(
        "keyframes",
        &page(
            "@keyframes pulse{from{color:rgb(255,0,0)} to{color:rgb(0,0,255)}} \
             #p{animation:pulse 1s linear infinite} #w{width:10px}",
            "<div id=p><span id=s>x<em id=e>y</em></span></div><div id=w></div>",
            "document.getElementById('w').style.width = (10 + n % 50) + 'px';",
        ),
        Some(false),
    );
}

/// R1 item 2: verify mode counts only replays that would have served an element. On a page whose
/// writes change an inherited value (children re-cascade because their parent changed, not because
/// a replay was wrong) it reports nothing.
#[test]
fn verify_counts_only_replays_that_would_have_served() {
    let page = page(
        ".a{color:rgb(200,0,0);font-size:12px} .b{color:rgb(0,0,200);font-size:20px}",
        "<div id=p class=a><p id=q>x<span id=s>y<em id=e>z</em></span></p></div><p id=r>w</p>",
        "document.getElementById('p').className = n % 2 ? 'b' : 'a';",
    );
    let before = retained_mismatches_for_test();
    let verified = run(&page, 8, RetainedStyles::Verify);
    assert!(verified.cascades > 0, "the verify run built");
    assert_eq!(
        retained_mismatches_for_test() - before,
        0,
        "replays a verify run reported wrong"
    );
}

#[test]
fn an_inherited_change_reaches_the_descendants() {
    assert_same_as_a_full_cascade(
        "inherited",
        &page(
            ".a{color:rgb(200,0,0);font-size:12px} .b{color:rgb(0,0,200);font-size:20px} em{margin-top:1em;display:block}",
            "<div id=p class=a><p id=q>x<span id=s>y<em id=e>z</em></span></p></div><p id=r>w</p>",
            "document.getElementById('p').className = n % 2 ? 'b' : 'a';",
        ),
    );
}

#[test]
fn a_sibling_selector_follows_its_sibling() {
    assert_same_as_a_full_cascade(
        "sibling",
        &page(
            ".on + p{color:rgb(0,128,0);margin-top:9px} .on ~ div{width:40px}",
            "<p id=a>a</p><p id=b>b</p><div id=c>c</div><div id=d>d</div>",
            "document.getElementById('a').className = n % 2 ? 'on' : '';",
        ),
    );
}

#[test]
fn a_structural_pseudo_class_follows_an_insert_and_a_removal() {
    assert_same_as_a_full_cascade(
        "nth-child",
        &page(
            "li:nth-child(2n){color:rgb(255,0,0)} li:first-child{margin-top:7px} li:last-child{width:50px;display:block}",
            "<ul id=u><li id=l1>1</li><li id=l2>2</li><li id=l3>3</li><li id=l4>4</li></ul>",
            "var u = document.getElementById('u'); if (n % 2) { var li = document.createElement('li'); \
             li.textContent = 'new'; u.insertBefore(li, u.firstChild); } else { u.removeChild(u.firstChild); }",
        ),
    );
}

#[test]
fn an_attribute_on_an_ancestor_restyles_its_descendants() {
    assert_same_as_a_full_cascade(
        "attribute",
        &page(
            "[data-k='1'] span{margin-top:5px;display:inline-block;color:rgb(9,9,9)}",
            "<div id=p><p><span id=s>x</span></p></div><span id=t>y</span>",
            "document.getElementById('p').setAttribute('data-k', String(n % 2));",
        ),
    );
}

#[test]
fn a_has_rule_follows_its_descendant() {
    assert_same_as_a_full_cascade(
        "has",
        &page(
            ".box{width:100px} .box:has(.on){background-color:rgb(255,0,0);width:60px}",
            "<div class=box id=x><p><i id=i>i</i></p></div><div class=box id=y></div>",
            "document.getElementById('i').className = n % 2 ? 'on' : '';",
        ),
    );
}

#[test]
fn a_custom_property_write_reaches_its_readers() {
    assert_same_as_a_full_cascade(
        "custom property",
        &page(
            "#r{--c:rgb(1,2,3);--w:10px} p{color:var(--c);width:var(--w)}",
            "<div id=r><p id=a>a</p><div><p id=b>b</p></div></div>",
            "var r = document.getElementById('r'); r.style.setProperty('--c', n % 2 ? 'rgb(9,8,7)' : 'rgb(1,2,3)'); \
             r.style.setProperty('--w', (10 + n) + 'px');",
        ),
    );
}

#[test]
fn a_hidden_elements_style_answers_after_its_write() {
    assert_same_as_a_full_cascade(
        "hidden",
        &page(
            ".h{display:none;color:rgb(0,0,0)} .h span{font-size:30px}",
            "<div class=h id=h><span id=s>x</span></div><div id=v>v</div>",
            "var h = document.getElementById('h'); h.style.color = 'rgb(' + n + ',0,0)'; h.style.left = n + 'px'; \
             h.style.display = n % 3 ? 'none' : 'block';",
        ),
    );
}

/// Prints `RETAINED-TILES n mode build_ms` (median over 9 frames of Multiply's tune, after 3).
#[test]
#[ignore]
fn measure_a_tune_frames_build_with_and_without_retained_styles() {
    for &n in &[1_000usize, 4_000, 8_000] {
        for mode in [
            RetainedStyles::Off,
            RetainedStyles::On,
            RetainedStyles::Boxes,
        ] {
            set_retained_styles_for_test(Some(mode));
            let (mut engine, view, _server) = load(&tiles(n, 10, TUNE));
            for _ in 0..3 {
                frame(&mut engine, view);
            }
            let mut ms = Vec::new();
            for _ in 0..9 {
                frame(&mut engine, view);
                ms.push(engine.relayout_stats(view).expect("view").last_build_ms);
            }
            set_retained_styles_for_test(None);
            ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            eprintln!(
                "RETAINED-TILES n {n} {mode:?} build_ms {:.2}",
                ms[ms.len() / 2]
            );
        }
    }
}

#[test]
fn an_insert_and_a_removal_among_block_siblings_splice() {
    assert_same_as_a_full_cascade(
        "block siblings",
        &page(
            "#u>div{height:10px} #u>div:nth-child(2n){width:30px;background-color:rgb(255,0,0)} \
             #u>div:first-child{margin-top:7px} #u>div:last-child{width:50px}",
            "<div id=u><div id=d1></div><div id=d2></div><div id=d3></div><div id=d4></div></div><p id=after>p</p>",
            "var u = document.getElementById('u'); if (n % 2) { var d = document.createElement('div'); \
             u.insertBefore(d, u.firstChild); } else { u.removeChild(u.firstChild); }",
        ),
    );
}

/// BOXES-DIFF (board report.html, `#error-container` emptied by `innerHTML = ''`): a written element
/// is spliced exactly as a full build has it. Written when a full build dropped an empty block with
/// nothing visible about it; a full build now keeps every element block, and the splice must too. The
/// restyle build kept the root's box before its parent's build decides to keep it, so the splice put
/// a box where a full build has none.
#[test]
fn a_written_empty_block_a_full_build_drops_is_not_spliced_in() {
    assert_same_as_a_full_build(
        "written empty block",
        &page(
            "#u>.h{height:10px}",
            "<div id=u><div class=h id=a></div><div id=e></div><div class=h id=b></div></div>",
            "document.getElementById('e').setAttribute('data-n', n); \
             document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
        ),
        Some(true),
    );
}

/// The same, from both sides: the written element is emptied and filled in turn, and the splice
/// matches a full build each time.
#[test]
fn a_written_block_emptied_and_filled_matches_a_full_build() {
    assert_same_as_a_full_build(
        "block emptied and filled",
        &page(
            "#u>.h{height:10px}",
            "<div id=u><div class=h id=a></div><div id=e></div><div class=h id=b></div></div>",
            "document.getElementById('e').innerHTML = n % 2 ? '<p>error</p>' : '';",
        ),
        None,
    );
}

/// #1611 R1 item 2: an inline split around a block (CSS 2.1 §9.2.1.1) is several boxes in the kept
/// tree: its pieces and the hoisted block beside them. A dropdown toggled closed builds its inline
/// whole, and a splice that put the fresh box over the first piece left the old hoisted items
/// painted. Toggled both ways each frame, every arm matches a full build.
#[test]
fn an_inline_split_around_a_block_and_unsplit_matches_a_full_build() {
    assert_same_as_a_full_build(
        "dropdown opened and closed",
        &page(
            ".menu .items{display:none}.menu.open .items{display:block;height:20px}",
            "<div id=u><span id=m class='menu open'>Menu<div class=items>items</div></span><div id=b>b</div></div>",
            "document.getElementById('m').className = n % 2 ? 'menu' : 'menu open';",
        ),
        None,
    );
}

/// BOXES-DIFF item 1 (the board's element-number-only differences): a full build numbers a box a
/// parent then drops, here a `display: contents` wrapper, so its later elements' numbers have a gap a
/// splice cannot know of. With the box tree kept, a full build numbers in tree order as a splice
/// does: the written element after the wrapper has one number either way.
#[test]
fn an_element_after_a_contents_wrapper_has_one_number_spliced_or_built() {
    assert_same_as_a_full_build(
        "after a contents wrapper",
        &page(
            "#u .h{height:10px}",
            "<div id=u><div style=\"display:contents\"><div class=h id=a></div></div><div class=h id=b></div></div>",
            "document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
        ),
        Some(true),
    );
}

/// BOXES-DIFF R1 (a): the element numbers a splice gives (and a full build now gives with the box tree
/// kept) are read between builds by the intrinsic-size cache and the layout memo, and the tree-reuse
/// memo (on by default) keeps the numbers of the build it snapshots. Whatever the numbering, what a page
/// sees must not move: after each frame, the border boxes and what is hit at their centres, for
/// elements after a `display: contents` wrapper, in a grid whose columns are sized by their content,
/// are the same with the box tree kept as with a full build.
#[test]
fn elements_after_a_contents_wrapper_read_and_hit_alike_spliced_or_built() {
    let page = page(
        "#g{display:grid;grid-template-columns:auto auto;width:400px} .w{display:contents} \
         #g div{height:12px;background-color:rgb(0,0,200)}",
        "<div id=g><div class=w><div id=a>aa</div><div id=b>bbbbbb</div></div><div id=c>c</div><div id=d>dddd</div></div>\
         <div id=after style=\"height:10px\"></div>",
        "document.getElementById('c').textContent = 'c'.repeat(1 + n % 7); \
         document.getElementById('after').style.width = (n % 50 + 10) + 'px';",
    );
    let read = "(function () { return ['a', 'b', 'c', 'd', 'after'].map(function (id) { \
                var r = document.getElementById(id).getBoundingClientRect(); \
                var e = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); \
                return id + ':' + [r.x, r.y, r.width, r.height].join(',') + '>' + (e ? e.id || e.tagName : 'none'); }).join(' '); })()";
    let mut runs = Vec::new();
    for mode in [RetainedStyles::Off, RetainedStyles::Boxes] {
        set_retained_styles_for_test(Some(mode));
        let (mut engine, view, _server) = load(&page);
        let spliced = splices_for_test().0;
        let mut seen = Vec::new();
        for _ in 0..8 {
            frame(&mut engine, view);
            seen.push(engine.execute_script(view, read).expect("read"));
        }
        runs.push((seen, splices_for_test().0 - spliced));
        set_retained_styles_for_test(None);
    }
    assert!(runs[1].1 > 0, "the kept-boxes run spliced (last miss {:?})", splices_for_test().1);
    for (i, (a, b)) in runs[0].0.iter().zip(&runs[1].0).enumerate() {
        assert_eq!(a, b, "frame {i}: a full build vs kept boxes");
    }
}

/// BOXES-DIFF receipt (head 765d73a3): one live-site capture of two had an image box 150x150 in the
/// splice and 184x184 in the full build, the same URL. The kept tree holds an image's natural size as
/// of its build; an image can reach the cache before its own relayout (`ImageLoaded`, a full build)
/// runs, and a script relayout in between spliced the stale box beside the written one. Here the
/// image lands in the cache between the kept build and the script write, with no relayout of its own.
#[test]
fn an_image_that_arrived_since_the_kept_build_is_not_spliced_stale() {
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196,
        137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 252, 207, 192, 80, 15, 0, 4, 133, 1, 128, 132, 169, 140, 33, 0, 0,
        0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
    let (mut engine, view, server) = load(
        "<!doctype html><style>body{margin:0} .h{height:10px}</style>\
         <div id=u><div class=h id=a></div><img id=im src=\"/late.png\"><div class=h id=b></div></div>",
    );
    let write = |engine: &mut Engine, width: u32| {
        engine
            .execute_script(view, &format!("document.getElementById('b').style.width = '{width}px'"))
            .expect("write");
    };
    // The kept tree: a full build, then a splice, with the image not in the cache.
    for width in [20, 30] {
        write(&mut engine, width);
        frame(&mut engine, view);
    }
    let (mismatches, spliced) = (splice_mismatches_for_test(), splices_for_test().0);
    // Not vacuous: the frames before the image did splice, so the kept tree was there to go stale.
    assert!(spliced > 0, "the frames before the image spliced (last miss {:?})", splices_for_test().1);
    // The image arrives; no relayout of its own runs before the next script write.
    let url = Url::parse(&format!("http://127.0.0.1:{}/late.png", server.port)).unwrap();
    engine.lctx.image_manager.insert_fetched(&url, Some("image/png"), PNG).expect("the PNG decodes");
    write(&mut engine, 40);
    frame(&mut engine, view);
    let (now, miss) = splices_for_test();
    set_retained_styles_for_test(None);
    assert_eq!(
        splice_mismatches_for_test() - mismatches,
        0,
        "a splice kept the image's size from before it arrived (spliced {}, last miss {miss:?})",
        now - spliced
    );
}

/// The #1304 follow-up (batch 108's receipt, the microsoft capture again, 1 of 2): the same stale
/// 150x150 image box, from an SVG image. Its natural size comes from the SVG cache, not the raster
/// cache the kept tree's image check followed, so its arrival did not refuse the splice. The SVG
/// arrives as fetched SVGs do (`keep_fetched_images`), and, as in the race the capture hit, the
/// script write comes before the image's own relayout runs.
#[test]
fn an_svg_image_that_arrived_since_the_kept_build_is_not_spliced_stale() {
    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="184" height="184"><rect width="184" height="184" fill="blue"/></svg>"#;
    set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
    let (mut engine, view, server) = load(
        "<!doctype html><style>body{margin:0} .h{height:10px}</style>\
         <div id=u><div class=h id=a></div><img id=im src=\"/late.svg\"><div class=h id=b></div></div>",
    );
    let write = |engine: &mut Engine, width: u32| {
        engine
            .execute_script(view, &format!("document.getElementById('b').style.width = '{width}px'"))
            .expect("write");
    };
    // The kept tree: a full build, then a splice, with the SVG not in.
    for width in [20, 30] {
        write(&mut engine, width);
        frame(&mut engine, view);
    }
    let (mismatches, spliced) = (splice_mismatches_for_test(), splices_for_test().0);
    assert!(spliced > 0, "the frames before the image spliced (last miss {:?})", splices_for_test().1);
    // The SVG arrives; the image's own relayout has not run before the next script write.
    let url = format!("http://127.0.0.1:{}/late.svg", server.port);
    let doc = rustkit_svg::SvgDocument::parse(SVG).expect("the SVG parses");
    engine.keep_fetched_images(
        view,
        FetchedImages { loaded: 0, svgs: vec![(url, doc)], failed: Vec::new(), gave_up: Vec::new(), offscreen: 0 },
    );
    engine.views[&view].lay.loaded_images.borrow_mut().due = false;
    write(&mut engine, 40);
    frame(&mut engine, view);
    let (now, miss) = splices_for_test();
    set_retained_styles_for_test(None);
    assert_eq!(
        splice_mismatches_for_test() - mismatches,
        0,
        "a splice kept the SVG image's size from before it arrived (spliced {}, last miss {miss:?})",
        now - spliced
    );
}

/// A written inline holding only a block is a culled inline: a full build makes it a block box
/// (`rebox_culled_inline`) before its parent keeps it. The splice's box for it must be that box.
#[test]
fn a_written_culled_inline_matches_a_full_build() {
    assert_same_as_a_full_build(
        "written culled inline",
        &page(
            "#u>.h{height:10px} #s>div{height:12px}",
            "<div id=u><div class=h id=a></div><span id=s><div id=in>in</div></span><div class=h id=b></div></div>",
            "document.getElementById('s').setAttribute('data-n', n); \
             document.getElementById('in').style.width = (n % 50 + 10) + 'px';",
        ),
        None,
    );
}

/// #1247 R1 item 1: a list item that is shown or hidden renumbers the items after it, and the dirty
/// set never marks them (a counter is not a selector). A box that comes or goes among list items is
/// not spliced. (RustKit draws no list markers and no `counter()` yet, so the display lists agree
/// either way; the refusal is what keeps them agreeing once it does.)
#[test]
fn a_list_item_shown_and_hidden_builds_in_full() {
    assert_same_as_a_full_build(
        "list item shown and hidden",
        &page(
            "li{height:10px}",
            "<ol id=o><li id=a>a</li><li id=b>b</li><li id=c>c</li></ol><p id=after>p</p>",
            "document.getElementById('a').style.display = n % 2 ? 'none' : '';",
        ),
        Some(false),
    );
}

/// An item inserted into or removed from a list: the write marks the list, so the splice builds the
/// whole list afresh (its root is the `<ol>`) and every item is numbered as a full build numbers it.
#[test]
fn an_insert_among_list_items_rebuilds_the_list() {
    assert_same_as_a_full_build(
        "list insert",
        &page(
            "li{height:10px}",
            "<ol id=o><li id=a>a</li><li id=b>b</li><li id=c>c</li></ol><p id=after>p</p>",
            "var o = document.getElementById('o'); if (n % 2) { var li = document.createElement('li'); \
             li.textContent = 'new'; o.insertBefore(li, o.firstChild); } else { o.removeChild(o.firstChild); }",
        ),
        None,
    );
}

/// #1247 R1 item 1, counters: block siblings that number themselves with `counter-increment` and
/// show the count in `::before`. The counter properties and `counter()` generate nothing in RustKit
/// yet (`rustkit_css::content::content_string`), so this pins that a splice still agrees with a full
/// build here; `spliced_build` says what must refuse it once counters are drawn.
#[test]
fn an_insert_among_counted_siblings_matches_a_full_build() {
    assert_same_as_a_full_build(
        "counters",
        &page(
            "#u{counter-reset:c} #u>div{height:10px;counter-increment:c} #u>div::before{content:counter(c) '.'}",
            "<div id=u><div id=d1></div><div id=d2></div><div id=d3></div></div>",
            "var u = document.getElementById('u'); if (n % 2) { var d = document.createElement('div'); \
             u.insertBefore(d, u.firstChild); } else { u.removeChild(u.firstChild); }",
        ),
        None,
    );
}

/// #1247 R1 item 2: an animation that ran while the kept tree was built and has ended since leaves
/// its value on boxes no write reaches. `#a` animates its opacity for 100 ms from one write and is not
/// written again; `#w` is written every frame except for the 15 after that write, so the animation
/// runs and ends in frames with no script relayout. Every splice after it must agree with a full
/// build, and the frames after it do splice.
#[test]
fn an_animation_that_ended_since_the_kept_build_leaves_no_value_behind() {
    set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
    let (mut engine, view, _server) = load(&page(
        "@keyframes fade{from{opacity:0.2} to{opacity:0.8}} #a{width:50px;height:50px;background-color:rgb(0,0,255)} \
         #a.go{animation:fade 100ms linear} #w{width:10px;height:5px}",
        "<div id=a></div><div id=w></div>",
        "if (window.GO && !window.WENT) { document.getElementById('a').className = 'go'; window.WENT = n; } \
         if (!window.WENT || window.WENT == n || n - window.WENT > 15) { \
         document.getElementById('w').style.width = (10 + n % 50) + 'px'; }",
    ));
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    engine.execute_script(view, "window.GO = true").expect("go");
    let (mismatches, splices) = (splice_mismatches_for_test(), splices_for_test().0);
    for _ in 0..30 {
        frame(&mut engine, view);
    }
    let (now, miss) = splices_for_test();
    set_retained_styles_for_test(None);
    assert_eq!(
        splice_mismatches_for_test() - mismatches,
        0,
        "splices after the animation differ from a full build"
    );
    assert!(
        now > splices,
        "the frames after the animation ended splice (last miss {miss:?})"
    );
}

/// #1247 delta R1: a script animation (`element.animate`) is applied in the build from the view's
/// script layer, and can start, run and fill in frames no build sees. `#a` is animated once to
/// opacity 0 (filled, 100 ms) in a frame with no other write, and `#w`, written every frame before,
/// is written again only 15 frames later: every splice must agree with a full build, and the frames
/// after the animation has filled splice again.
#[test]
fn a_script_animation_started_after_the_kept_build_leaves_no_value_behind() {
    set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
    let (mut engine, view, _server) = load(&page(
        "#a{width:50px;height:50px;background-color:rgb(0,0,255)} #w{width:10px;height:5px}",
        "<div id=a></div><div id=w></div>",
        "if (window.GO && !window.WENT) { document.getElementById('a').animate([{opacity:1},{opacity:0}], \
         {duration:100, fill:'forwards'}); window.WENT = n; } \
         if (!window.WENT || n - window.WENT > 15) { \
         document.getElementById('w').style.width = (10 + n % 50) + 'px'; }",
    ));
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    engine.execute_script(view, "window.GO = true").expect("go");
    let (mismatches, _) = (splice_mismatches_for_test(), ());
    for _ in 0..20 {
        frame(&mut engine, view);
    }
    let splices = splices_for_test().0;
    for _ in 0..5 {
        frame(&mut engine, view);
    }
    let (now, miss) = splices_for_test();
    set_retained_styles_for_test(None);
    assert_eq!(
        splice_mismatches_for_test() - mismatches,
        0,
        "splices around a script animation differ from a full build"
    );
    assert!(
        now > splices,
        "the frames after the animation filled splice (last miss {miss:?})"
    );
}

/// TREE-REUSE step (1): a task that writes and then reads geometry. The read forces a full build;
/// the end-of-task relayout built the whole document again (`no kept tree`: the forced build let the
/// kept tree go). With the forced build's tree kept, the relayout splices into it: one full build
/// per frame, not two. FORCED-SUBTREE-BUILD: the forced read splices too, so a frame builds only
/// the written tiles, and none of the stage's 1,002 elements twice.
const TUNE_THEN_READ: &str = "var N = document.querySelectorAll('.tile').length; \
    var a = document.getElementById('t' + (10 + n) % N), b = document.getElementById('t' + n % N), \
    c = document.getElementById('t' + (n + 5) % N); \
    a.style.display = ''; b.style.display = 'none'; c.style.left = (n * 3 % 700) + 'px'; \
    window.R = c.offsetLeft;";

#[test]
fn a_tune_frame_that_reads_geometry_builds_only_the_written_tiles() {
    set_retained_styles_for_test(Some(RetainedStyles::Boxes));
    let (mut engine, view, _server) = load(&tiles(1_000, 10, TUNE_THEN_READ));
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    let mut per_frame = Vec::new();
    for _ in 0..5 {
        let before = built_elements_for_test();
        frame(&mut engine, view);
        per_frame.push(built_elements_for_test() - before);
    }
    let miss = splices_for_test().1;
    set_retained_styles_for_test(None);
    // A full build walks the stage's 1,002 elements; each splice builds the written tiles and
    // the path down to them.
    assert!(
        per_frame.iter().all(|&b| b > 0 && b <= 30),
        "elements built per frame (a forced read, then the relayout): {per_frame:?} (last miss {miss:?})"
    );
}

#[test]
fn tiles_written_then_read_keep_a_full_builds_boxes() {
    assert_same_as_a_full_cascade("tiles then read", &tiles(200, 10, TUNE_THEN_READ));
}

/// R1 item 5: the memo holds a style per element. After a stretch of relayouts that script writes
/// did not ask for, the view lets it go and records none; script writes start it again.
#[test]
fn a_stretch_without_script_relayouts_lets_the_styles_go() {
    set_retained_styles_for_test(Some(RetainedStyles::On));
    let (mut engine, view, _server) = load(&tiles(200, 10, TUNE));
    frame(&mut engine, view);
    frame(&mut engine, view);
    let held = |engine: &Engine| {
        engine.views[&view]
            .retained_styles
            .as_ref()
            .map_or(0, |m| m.styles.len())
    };
    assert!(
        held(&engine) > 200,
        "script relayouts keep a style per element: {}",
        held(&engine)
    );
    engine
        .execute_script(view, "window.STOP = true")
        .expect("stop");
    for _ in 0..12 {
        engine.relayout(view).expect("relayout");
    }
    assert_eq!(
        held(&engine),
        0,
        "styles held after 12 relayouts script did not ask for"
    );
    engine
        .execute_script(view, "window.STOP = false")
        .expect("go");
    for _ in 0..3 {
        frame(&mut engine, view);
    }
    set_retained_styles_for_test(None);
    assert!(
        held(&engine) > 200,
        "script relayouts keep them again: {}",
        held(&engine)
    );
}

/// BOXES-DIFF: the tune frames above, from fixed points of the tune (the frame counter `n` decides
/// which tiles come and go; it runs during the load, so the test above meets a different point each
/// run). A tile coming or going is a miss for the paint-only path, and two in a row start its
/// cooldown, which let the kept box tree go: the next relayout found `no kept tree` and built the
/// page (1,002 elements). With the box tree kept, the cooldown keeps it. Which points build the page
/// also depends on which tiles the load left shown, so this takes five: on develop a sweep of the
/// points 0 to 39 built the page from 35, and a run of this test from 7; with the fix the sweep kept
/// the tree from every point.
#[test]
fn a_paint_only_miss_cooldown_keeps_the_box_tree() {
    let mut built_the_page = Vec::new();
    for start in [7, 11, 12, 25, 35] {
        set_retained_styles_for_test(Some(RetainedStyles::Boxes));
        let (mut engine, view, _server) = load(&tiles(1_000, 10, TUNE));
        engine
            .execute_script(view, &format!("n = {start}"))
            .expect("n");
        for _ in 0..3 {
            frame(&mut engine, view);
        }
        let mut per_frame = Vec::new();
        for _ in 0..5 {
            let before = built_elements_for_test();
            frame(&mut engine, view);
            per_frame.push(built_elements_for_test() - before);
        }
        set_retained_styles_for_test(None);
        if !per_frame.iter().all(|&b| b > 0 && b <= 20) {
            built_the_page.push(format!(
                "from n = {start}: {per_frame:?} (last miss {:?})",
                splices_for_test().1
            ));
        }
    }
    assert!(
        built_the_page.is_empty(),
        "elements built per frame (3 tiles written of 1,000):\n{}",
        built_the_page.join("\n")
    );
}

/// RETAINED-STYLES-SPLICE cluster A (D2 boxes-verify: the mask-image and clip-path WPT pages, x,
/// bing): an element inside an inline `<svg>` has no box of its own; the `<svg>`'s one box draws it,
/// keyed by the markup of the whole subtree. A splice that builds only the written element leaves
/// that box as it was. WPT css-masking/clip-path/clip-path-transform-mutated-001.html's write.
#[test]
fn a_style_write_inside_an_inline_svg_matches_a_full_build() {
    assert_same_as_a_full_build(
        "clipPath transform",
        &page(
            "#target{width:100px;height:100px;background-color:green;clip-path:url(#clip)}",
            r#"<div id="target"></div><svg><clipPath id="clip"><rect width="1" height="1"/></clipPath></svg>"#,
            "document.getElementById('clip').style.transform = 'scale(' + (n % 7 + 1) * 10 + ')';",
        ),
        None,
    );
}

/// Cluster A: an attribute of a shape.
#[test]
fn an_attribute_write_on_an_svg_shape_matches_a_full_build() {
    assert_same_as_a_full_build(
        "rect width",
        &page(
            "",
            "<svg width=100 height=100><rect id=r width=10 height=10 fill=green /></svg>",
            "document.getElementById('r').setAttribute('width', n % 9 * 10 + 10);",
        ),
        None,
    );
}

/// Cluster A: a class written on HTML inside a `<foreignObject>` (WPT css-masking/mask-image/
/// mask-clip-5.html's markup).
#[test]
fn a_class_write_inside_a_foreign_object_matches_a_full_build() {
    assert_same_as_a_full_build(
        "foreignObject content class",
        &page(
            "foreignObject.mask{mask-repeat:no-repeat;mask-image:url(nothere.svg)} \
             foreignObject.mask > div.content{background-color:blue;width:100%;height:100%} .zz{color:red;width:33px}",
            r#"<svg width="200" height="200"><foreignObject class="mask" x="50" y="50" width="150" height="150"><div class="content"></div></foreignObject></svg>"#,
            "document.querySelector('.content').classList.toggle('zz');",
        ),
        None,
    );
}

/// Cluster A, the same shape outside SVG: a `<select>` draws its options' labels, and an option has
/// no box of its own.
#[test]
fn an_option_text_write_matches_a_full_build() {
    assert_same_as_a_full_build(
        "option label",
        &page("", "<select><option id=o>a</option></select>", "document.getElementById('o').textContent = 'opt' + n;"),
        None,
    );
}

/// RETAINED-STYLES-SPLICE cluster B (D2 boxes-verify: list-marker-symbol-bidi, text-transform-
/// tailoring-003, walmart, shopify): a box's identity selector (the geometry oracle's join key) is
/// its element's path of tag, class and `:nth-of-type` segments. A class no rule reads restyles
/// nothing, so the splice keeps the element and its subtree, and their selectors name the old class.
#[test]
fn a_class_no_rule_reads_renames_the_kept_subtree_like_a_full_build() {
    assert_same_as_a_full_build(
        "unread class on an ancestor",
        &page(
            "#u .h{height:10px}",
            "<div id=u><div class=w><div class=h></div></div><div class=h id=b></div></div>",
            "document.querySelector('.w').classList.toggle('zz'); \
             document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
        ),
        Some(true),
    );
}

/// Cluster B: an id no rule reads (an element with an id reports `#id`).
#[test]
fn an_id_no_rule_reads_renames_the_kept_box_like_a_full_build() {
    assert_same_as_a_full_build(
        "unread id",
        &page(
            "#u .h{height:10px}",
            "<div id=u><div class=h></div><div class=h id=b></div></div>",
            "var e = document.querySelector('#u > .h'); if (n % 2) e.id = 'named'; else e.removeAttribute('id'); \
             document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
        ),
        Some(true),
    );
}

/// Cluster B: an element inserted before same-tag siblings renumbers their `:nth-of-type`
/// segments, and every selector under them.
#[test]
fn an_insert_renumbers_the_later_siblings_selectors_like_a_full_build() {
    assert_same_as_a_full_build(
        "insert before same-tag siblings",
        &page(
            "#u div{height:10px}",
            "<div id=u><div><p></p></div><div><p></p></div></div><div id=b></div>",
            "var u = document.getElementById('u'); \
             if (n % 2) u.insertBefore(document.createElement('div'), u.firstChild); else u.removeChild(u.firstChild); \
             document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
        ),
        None,
    );
}

/// Cluster D (yahoojp, instagram): an inline svg's paint moved with no write reaching it (there, an
/// ancestor link in the focus chain with a `:focus` paint rule, between a forced build and the
/// relayout that spliced into its tree). The kept svg box kept the key, and so the raster, of its
/// old paint. Whatever moves the paint map, a kept svg box whose key is not its current styled
/// markup's is built again: the test moves the focus chain itself, with nothing marked.
#[test]
fn a_kept_svg_whose_paint_moved_is_built_again() {
    set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
    forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::Off));
    let p = page(
        "a{display:block;width:100px;height:30px} a:focus svg path{fill:red} svg path{fill:green} #b{height:10px}",
        "<a id=a href=#><svg width=24 height=24><path d='M0 0h24v24H0z'/></svg></a><div id=b></div>",
        "document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
    );
    let (mut engine, view, _server) = load(&p);
    let (before, spliced) = (splice_mismatches_for_test(), splices_for_test().0);
    for i in 0..8 {
        if i == 3 {
            let state = engine.views.get(&view).expect("view");
            let document = state.document.clone().expect("document");
            let mut chain = Vec::new();
            let mut at = document.get_element_by_id("a");
            while let Some(n) = at {
                chain.push(n.id.raw());
                at = n.parent();
            }
            *state.lay.focus_chain.borrow_mut() = chain;
        }
        frame(&mut engine, view);
    }
    let (mismatches, spliced) = (splice_mismatches_for_test() - before, splices_for_test().0 - spliced);
    set_retained_styles_for_test(None);
    forced_reuse::set_mode_for_test(None);
    assert!(spliced >= 4, "the frames spliced ({spliced})");
    assert_eq!(mismatches, 0, "a kept svg box kept its old paint");
}

/// Cluster E (chatgpt): a class write took `display: contents` off an element. Its kept box was
/// a contents box with its children's boxes beside it in the parent; the splice put the new block
/// (with the children inside) in its place and left the old children beside it: 3 children where
/// a full build has 1.
#[test]
fn an_element_that_stops_being_display_contents_matches_a_full_build() {
    assert_same_as_a_full_cascade(
        "contents off",
        &page(
            ".c{display:contents} #w{height:10px} #p > div{min-height:5px}",
            "<div id=w></div><div id=p><div id=r class=c><div>a</div><div>b</div></div></div>",
            "if (n == 3) document.getElementById('r').classList.remove('c'); \
             if (n == 6) document.getElementById('r').classList.add('c'); \
             document.getElementById('w').style.width = (n % 50 + 10) + 'px';",
        ),
    );
}

/// #1791 R1 finding 1: the svg of [`a_kept_svg_whose_paint_moved_is_built_again`], slotted into a
/// shadow host. Cluster D makes it a root, but the plan walked DOM parents (host, ..., body) and
/// the build walks the flat tree (host, its shadow root's slot, the svg): the build never reached
/// the svg, and the splice took "no fresh box" as "the box went" and removed it from the host's.
#[test]
fn a_slotted_svg_whose_paint_moved_is_built_again() {
    set_retained_styles_for_test(Some(RetainedStyles::BoxesVerify));
    forced_reuse::set_mode_for_test(Some(forced_reuse::Mode::Off));
    let p = page(
        "a{display:block;width:100px;height:30px} x-i{display:block} svg{display:block} \
         a:focus svg path{fill:red} svg path{fill:green} #b{height:10px}",
        "<a id=a href=#><x-i id=h><svg width=24 height=24><path d='M0 0h24v24H0z'/></svg></x-i></a><div id=b></div>\
         <script>document.getElementById('h').attachShadow({mode:'open'}).innerHTML = '<slot></slot>';</script>",
        "document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
    );
    let (mut engine, view, _server) = load(&p);
    let (before, spliced) = (splice_mismatches_for_test(), splices_for_test().0);
    for i in 0..8 {
        if i == 3 {
            let state = engine.views.get(&view).expect("view");
            let document = state.document.clone().expect("document");
            let mut chain = Vec::new();
            let mut at = document.get_element_by_id("a");
            while let Some(n) = at {
                chain.push(n.id.raw());
                at = n.parent();
            }
            *state.lay.focus_chain.borrow_mut() = chain;
        }
        frame(&mut engine, view);
    }
    let (mismatches, spliced) = (splice_mismatches_for_test() - before, splices_for_test().0 - spliced);
    set_retained_styles_for_test(None);
    forced_reuse::set_mode_for_test(None);
    assert!(spliced >= 4, "the frames spliced ({spliced})");
    assert_eq!(mismatches, 0, "a slotted svg's kept box went missing or kept its old paint");
}

/// #1791 R1 finding 1, the same path for other elements: a class write on an element inside a
/// subtree slotted into a shadow host makes it a root the plan reached by DOM parents. (A write on
/// the slotted element itself, or in the shadow tree, takes the full path in the dirty set.)
/// Replaced elements and form controls, and a plain div, each in a slotted block whose box holds
/// only block boxes (where the splice removes a box it takes as gone).
#[test]
fn a_write_to_a_slotted_element_matches_a_full_build() {
    for (name, element) in [
        ("div", "<div id=e></div>"),
        ("img", "<img id=e src='about:blank' alt=''>"),
        ("video", "<video id=e></video>"),
        ("canvas", "<canvas id=e></canvas>"),
        ("iframe", "<iframe id=e></iframe>"),
        ("input", "<input id=e>"),
        ("select", "<select id=e><option>a</option></select>"),
        ("textarea", "<textarea id=e></textarea>"),
        ("button", "<button id=e>b</button>"),
    ] {
        assert_same_as_a_full_build(
            &format!("slotted {name}"),
            &page(
                "x-i{display:block} #w{display:block} #w > *{display:block;width:40px;height:20px;margin:0;border:0;padding:0} \
                 #w > .big{width:60px} #b{height:10px}",
                &format!(
                    "<x-i id=h><div id=w>{element}</div></x-i><div id=b></div>\
                     <script>document.getElementById('h').attachShadow({{mode:'open'}}).innerHTML = '<slot></slot>';</script>"
                ),
                "if (n % 2) document.getElementById('e').classList.toggle('big'); \
                 document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
            ),
            Some(true),
        );
    }
}

/// #1791 R1 finding 2: cluster B's identity refresh walked DOM children and parents, so a class
/// or id write on an ancestor of a shadow host left the shadow tree's boxes with the old class in their
/// selector, and gave the host's light children DOM paths where a full build spells slot paths.
#[test]
fn a_class_or_id_write_above_a_shadow_host_renames_its_flat_tree_like_a_full_build() {
    assert_same_as_a_full_build(
        "class above a host",
        &page(
            "#b{height:10px} .w{min-height:1px} .in{min-height:2px}",
            "<div id=u><div class=w><x-c id=h><p class=q></p></x-c></div><div class=h id=b></div></div>\
             <script>document.getElementById('h').attachShadow({mode:'open'}).innerHTML = \
             '<div class=in><slot></slot></div>';</script>",
            "if (n == 3) document.querySelector('.w').classList.add('zz'); \
             if (n == 6) document.querySelector('.w').classList.remove('zz'); \
             document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
        ),
        None,
    );
    assert_same_as_a_full_build(
        "id above a host",
        &page(
            "#b{height:10px} .w{min-height:1px} .in{min-height:2px}",
            "<div id=u><div class=w><x-c id=h><p class=q></p></x-c></div><div class=h id=b></div></div>\
             <script>document.getElementById('h').attachShadow({mode:'open'}).innerHTML = \
             '<div class=in><slot></slot></div>';</script>",
            "if (n == 3) document.querySelector('.w').id = 'zz'; \
             if (n == 6) document.querySelector('.w').removeAttribute('id'); \
             document.getElementById('b').style.width = (n % 50 + 10) + 'px';",
        ),
        None,
    );
}

/// #2945 case (1): a geometry write, a forced read, then a paint-only write in the same frame. The
/// frame's log is relative to the published tree, so the width written before the forced read
/// still reaches the frame's build.
#[test]
fn a_paint_write_after_a_forced_read_keeps_the_width_written_before_it() {
    assert_same_as_a_full_cascade(
        "width, read, colour",
        &page(
            "#e{height:20px;background:#08f}",
            "<div id=e></div>",
            "var e = document.getElementById('e'); e.style.width = (100 + n * 7) + 'px'; e.offsetWidth; \
             e.style.color = n % 2 ? 'red' : 'blue';",
        ),
    );
}

/// #2945 case (2): `style` A (published), B, a forced read, then C. A rule on `[style*=A]` must be
/// tested against A to C, not B to C.
#[test]
fn an_attribute_rule_is_tested_against_the_published_value_across_a_forced_read() {
    assert_same_as_a_full_cascade(
        "style A, B, read, C",
        &page(
            "#e{height:20px;background:#08f} #e[style*=\"30px\"]{background:#f00}",
            "<div id=e style=\"width: 30px\"></div>",
            "var e = document.getElementById('e'); e.style.width = '40px'; e.offsetWidth; \
             e.style.width = n % 2 ? '30px' : '50px';",
        ),
    );
}

/// #1840 R2: svg content styled for a read, then more than `HIDDEN_WALK_GRACE_BUILDS` restyle
/// builds with no read of it (its svg leaves `svg_walked`), then a paint-only theme write on the
/// svg (`style.color`). The restyle builds the svg again but neither styled its content nor dropped
/// the old notes: the path read the old black. Chrome 148.0.7778.216 reads `rgb(0, 0, 0)` then
/// `rgb(255, 0, 0)` (the same page with timers for frames, `--dump-dom`).
#[test]
fn svg_content_read_after_a_quiet_spell_follows_a_restyle() {
    set_retained_styles_for_test(Some(RetainedStyles::On));
    // 50 filler elements: a restyle build builds a handful, a full build every one. The frames
    // write paint alone (LPF1's restyle path).
    let body = format!(
        "<div id=t><svg width=20 height=20><path id=p d=\"M0 0h10v10z\"/></svg></div><div id=m></div>{}",
        "<p>x</p>".repeat(50)
    );
    let (mut engine, view, _server) = load(&page(
        "#t{color:rgb(0,0,0)} #t.dark{color:rgb(255,0,0)} #m{position:relative}",
        &body,
        "document.getElementById('m').style.backgroundColor = 'rgb(' + n + ',0,0)';",
    ));
    let read = |engine: &mut Engine| {
        engine
            .execute_script(view, "getComputedStyle(document.getElementById('p')).color")
            .expect("read")
    };
    let before = read(&mut engine);
    let restyle = |engine: &mut Engine| {
        let built = built_elements_for_test();
        frame(engine, view);
        (1..20).contains(&(built_elements_for_test() - built))
    };
    let partial = (0..(HIDDEN_WALK_GRACE_BUILDS as usize + 4)).filter(|_| restyle(&mut engine)).count();
    engine
        .execute_script(view, "document.querySelector('svg').style.color = 'rgb(255, 0, 0)'")
        .expect("svg colour");
    let restyled = restyle(&mut engine);
    let after = read(&mut engine);
    set_retained_styles_for_test(None);
    assert!(partial > HIDDEN_WALK_GRACE_BUILDS as usize && restyled, "restyle builds: {partial}, theme {restyled}");
    assert_eq!(
        (before.as_str(), after.as_str()),
        ("String(\"rgb(0, 0, 0)\")", "String(\"rgb(255, 0, 0)\")"),
        "the path's colour before and after the svg's colour write"
    );
}
