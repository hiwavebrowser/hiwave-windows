//! Z-plan C3: what `getComputedStyle` reads back for `display`, `z-index`
//! and custom properties. The computed `display` was published from the
//! engine's layout enum, so `<li>` read `block` and `flow-root` read
//! `block`; an element the box tree dropped (an empty `<div>`) read `none`;
//! `z-index: 0` read `auto`; `getPropertyValue('--x')` read `''`. Expected
//! values are Chromium 143's answers on this hand-made page unless a test
//! says it pins a gap.

use super::*;

const PAGE: &str = r#"<!doctype html><style>
    body { --x: 7px; --y: a b; --fgColor-default: red; margin: 0 }
    #own { --x: 9px; --z: 1 }
    #ib { display: inline-block } #if { display: inline-flex } #ig { display: inline-grid }
    #fr { display: flow-root } #ct { display: contents } #wb { display: -webkit-box }
    #ili { display: inline list-item } #bf { display: block flow } #ifr { display: inline flow-root }
    #ali { display: list-item }
    #z0 { position: relative; z-index: 0 } #zauto { position: relative } #zneg { position: absolute; z-index: -1 }
    #zstatic { z-index: 0 }
    #hidden { display: none; color: rgb(1, 2, 3) }
    </style><body>
    <div id="div">div</div><div id="empty"></div><span id="span">span</span><span id="emptyspan"></span>
    <ul><li id="li">li</li></ul><div id="ali">ali</div>
    <table id="table"><caption id="caption">c</caption><thead id="thead"><tr id="tr"><th id="th">h</th></tr></thead>
    <tbody id="tbody"><tr><td id="td">d</td></tr></tbody><tfoot id="tfoot"><tr><td>f</td></tr></tfoot></table>
    <div id="ib">ib</div><div id="if">if</div><div id="ig">ig</div><div id="fr">fr</div>
    <div id="ct"><span>ct</span></div><div id="wb">wb</div><span id="ili">ili</span>
    <div id="bf">bf</div><span id="ifr">ifr</span>
    <div id="z0">z0</div><div id="zauto">zauto</div><div id="zneg">zneg</div><div id="zstatic">zs</div>
    <div id="hidden">h<span id="inhidden">i</span></div>
    <div id="inherits">v</div><div id="own">o<span id="ownchild">oc</span></div>
    </body>"#;

fn loaded() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, PAGE).expect("load_html");
    (engine, id)
}

fn eval(engine: &mut Engine, id: EngineViewId, script: &str) -> String {
    let out = engine
        .execute_script(id, &format!("String(eval({script:?}))"))
        .expect("script");
    out.strip_prefix("String(\"")
        .and_then(|s| s.strip_suffix("\")"))
        .unwrap_or_else(|| panic!("{script} evaluated to {out}"))
        .replace("\\\"", "\"")
}

fn read(engine: &mut Engine, id: EngineViewId, element: &str, property: &str) -> String {
    eval(
        engine,
        id,
        &format!(
            "getComputedStyle(document.getElementById('{element}')).getPropertyValue('{property}')"
        ),
    )
}

/// Every `(element, property, Chrome's value)` in `cases` reads the same
/// here; the failures are reported together, one per line.
fn assert_reads(engine: &mut Engine, id: EngineViewId, cases: &[(&str, &str, &str)]) {
    let mut wrong = Vec::new();
    for (element, property, chrome) in cases {
        let got = read(engine, id, element, property);
        if got != *chrome {
            wrong.push(format!(
                "#{element} {property}: chrome {chrome:?}, engine {got:?}"
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} reads differ from Chrome:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

#[test]
fn builtin_elements_read_chromes_display_keyword() {
    let (mut e, id) = loaded();
    assert_reads(
        &mut e,
        id,
        &[
            ("div", "display", "block"),
            ("span", "display", "inline"),
            ("li", "display", "list-item"),
            ("table", "display", "table"),
            ("caption", "display", "table-caption"),
            ("thead", "display", "table-header-group"),
            ("tbody", "display", "table-row-group"),
            ("tfoot", "display", "table-footer-group"),
            ("tr", "display", "table-row"),
            ("td", "display", "table-cell"),
            ("th", "display", "table-cell"),
        ],
    );
}

#[test]
fn authored_display_values_read_back_as_chrome_serialises_them() {
    let (mut e, id) = loaded();
    assert_reads(
        &mut e,
        id,
        &[
            ("ib", "display", "inline-block"),
            ("if", "display", "inline-flex"),
            ("ig", "display", "inline-grid"),
            ("fr", "display", "flow-root"),
            ("ct", "display", "contents"),
            ("wb", "display", "-webkit-box"),
            ("ali", "display", "list-item"),
            ("ili", "display", "inline list-item"),
            ("bf", "display", "block"),
            ("ifr", "display", "inline-block"),
        ],
    );
}

/// GCS1 lane, 2026-10-30: an empty `<div>` read `display: none`. The box
/// tree drops an empty block with nothing visible about it, and an element
/// with no box after a layout was reported as not rendered.
#[test]
fn an_element_the_box_tree_dropped_reads_its_computed_style() {
    let (mut e, id) = loaded();
    assert_reads(
        &mut e,
        id,
        &[
            ("empty", "display", "block"),
            ("empty", "visibility", "visible"),
            ("emptyspan", "display", "inline"),
            ("emptyspan", "color", "rgb(0, 0, 0)"),
        ],
    );
}

/// An empty block with nothing visible about it keeps its box (it used to be
/// dropped), so it has a used width: the containing block's, as Chrome reads.
#[test]
fn a_dropped_empty_block_reads_its_used_width() {
    let (mut e, id) = loaded();
    assert_reads(&mut e, id, &[("empty", "width", "1280px")]);
}

#[test]
fn a_display_none_element_reads_none_with_its_cascaded_style() {
    let (mut e, id) = loaded();
    assert_reads(
        &mut e,
        id,
        &[
            ("hidden", "display", "none"),
            ("hidden", "color", "rgb(1, 2, 3)"),
        ],
    );
}

/// LIMITS_LEDGER (#501), YAHOO-Y1: a descendant of a `display: none`
/// subtree reads its own computed value in Chrome, not `none`. The build
/// stopped at the `display: none` element and styled nothing under it, so a
/// descendant read the "no box" fallback, `none`. yahoo's ad-block check
/// reads exactly this on bait elements, and took HiWave for an ad blocker.
#[test]
fn a_descendant_of_a_display_none_subtree_reads_its_own_display() {
    let (mut e, id) = loaded();
    assert_reads(
        &mut e,
        id,
        &[
            ("inhidden", "display", "inline"),
            ("inhidden", "color", "rgb(1, 2, 3)"),
        ],
    );
}

/// YAHOO-Y1: the hidden subtree and `<head>` as script reads them. yahoo's
/// ad-block check appends an absolutely positioned `inline-block` `<ins>`
/// to `<head>` and calls getComputedStyle: Chrome reads `block`
/// (blockified), HiWave read `none` for everything under a box-less
/// ancestor, so the page loaded its anti-adblock recovery script. Values:
/// Chrome for Testing 148.0.7778.216 on this page.
const HIDDEN_PAGE: &str = r#"<!doctype html><html><head><style>
    #hidden { display: none; color: rgb(1, 2, 3) }
    .ad { color: rgb(4, 5, 6) }
    #hib { display: inline-block } #habs { position: absolute; display: inline-block } #hflex { display: flex }
    </style></head><body>
    <div id="hidden">h<span id="inhidden">i</span><span id="hib">x</span><span id="habs">y</span><div id="hflex"><span id="deep">z</span></div></div>
    <script>
    var e = document.createElement('ins'); e.id = 'headins'; e.className = 'ad';
    e.style = 'display:inline-block; width:300px !important; height:250px !important; position: absolute; top: -10000px; left: -10000px; visibility: visible';
    document.head.appendChild(e);
    var d = document.createElement('div'); d.id = 'headdiv'; document.head.appendChild(d);
    var s = document.createElement('span'); s.id = 'headspan'; d.appendChild(s);
    </script></body></html>"#;

fn loaded_hidden() -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, HIDDEN_PAGE).expect("load_html");
    (engine, id)
}

#[test]
fn a_display_none_subtree_reads_each_elements_own_display() {
    let (mut e, id) = loaded_hidden();
    assert_reads(
        &mut e,
        id,
        &[
            ("hidden", "display", "none"),
            ("inhidden", "display", "inline"),
            ("inhidden", "visibility", "visible"),
            ("hib", "display", "inline-block"),
            ("habs", "display", "block"),
            ("hflex", "display", "flex"),
            ("deep", "display", "block"),
            ("deep", "color", "rgb(1, 2, 3)"),
        ],
    );
}

#[test]
fn an_element_appended_to_head_reads_its_own_computed_style() {
    let (mut e, id) = loaded_hidden();
    assert_reads(
        &mut e,
        id,
        &[
            ("headins", "display", "block"),
            ("headins", "color", "rgb(4, 5, 6)"),
            ("headins", "visibility", "visible"),
            ("headins", "position", "absolute"),
            ("headdiv", "display", "block"),
            ("headdiv", "color", "rgb(0, 0, 0)"),
            ("headspan", "display", "inline"),
        ],
    );
    let head = eval(&mut e, id, "getComputedStyle(document.head).display");
    assert_eq!(head, "none", "<head> itself stays display: none");
}

/// yahoo.com's ad-block check (benji, inline in the document): a script-made `<ins>` with an
/// inline `display: inline-block` goes into `<head>`, takes ad class names one by one, and reads
/// `display`/`visibility` back; `none` or `hidden` means "an ad blocker hid it". Reading `none`
/// here made yahoo load its ad-recovery script (ADSHIELD-RETRY-LOOP). Chrome for Testing
/// 148.0.7778.216: `block` (absolute positioning blockifies inline-block), `visible`, `absolute`.
/// Chrome also reads `width: 300px` (the computed value of a boxless element); RustKit reads
/// `0px`, a separate gap (row HIDDEN-BOXLESS-WIDTH) the check does not read.
#[test]
fn a_script_made_ins_in_head_reads_its_inline_display_for_every_class() {
    let (mut e, id) = loaded();
    eval(
        &mut e,
        id,
        "(() => { const e = document.createElement('ins'); e.id = 'adunit'; \
         e.style = 'display:inline-block; width:300px !important; height:250px !important; \
         position: absolute; top: -10000px; left: -10000px; visibility: visible'; \
         document.head.appendChild(e); return 1; })()",
    );
    let mut wrong = Vec::new();
    for class in ["", "ad", "adsbygoogle", "banner_ad"] {
        let got = eval(
            &mut e,
            id,
            &format!(
                "(() => {{ const e = document.getElementById('adunit'); e.className = '{class}'; \
                 const s = getComputedStyle(e); \
                 return [s.display, s.visibility, s.position].join(' '); }})()"
            ),
        );
        if got != "block visible absolute" {
            wrong.push(format!(
                "class {class:?}: chrome \"block visible absolute\", engine {got:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// LIMITS_LEDGER (#501): `z-index: 0` read `auto`.
#[test]
fn z_index_zero_reads_zero_and_auto_reads_auto() {
    let (mut e, id) = loaded();
    assert_reads(
        &mut e,
        id,
        &[
            ("z0", "z-index", "0"),
            ("zauto", "z-index", "auto"),
            ("zneg", "z-index", "-1"),
            ("zstatic", "z-index", "0"),
            ("div", "z-index", "auto"),
        ],
    );
}

/// LIMITS_LEDGER (#501): custom properties were not published, so
/// `getPropertyValue('--x')` read `''` where Chrome reads the cascaded
/// (inherited) value.
#[test]
fn custom_properties_read_the_cascaded_value() {
    let (mut e, id) = loaded();
    assert_reads(
        &mut e,
        id,
        &[
            ("inherits", "--x", "7px"),
            // Custom property names are case-sensitive (Primer's
            // `--fgColor-*`): no kebab-casing on the way in.
            ("inherits", "--fgColor-default", "red"),
            ("ownchild", "--fgColor-default", "red"),
            ("inherits", "--fgcolor-default", ""),
            ("inherits", "--y", "a b"),
            ("own", "--x", "9px"),
            ("own", "--z", "1"),
            ("ownchild", "--x", "9px"),
            ("ownchild", "--y", "a b"),
            ("ownchild", "--z", "1"),
            ("inherits", "--z", ""),
            ("inherits", "--missing", ""),
        ],
    );
}

/// #1670 cost: a build styles nothing under a `display: none` element until
/// script reads one of its elements. Eagerly styled, every build of yahoo
/// cost a third more (develop 63 ms, eager 83.5 ms). Same page with and
/// without a 300-element hidden subtree: the loads run the same cascades
/// but for the subtree's root. Run by the headless engine suite (CI and gate
/// stage 1).
#[test]
fn a_hidden_subtree_no_script_reads_costs_no_cascades() {
    let cascades_for = |hidden: &str| {
        let page = format!(
            "<!doctype html><style>#h {{ display: none }} .c {{ color: rgb(1, 2, 3) }}</style><body><p>x</p>{hidden}</body>"
        );
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let id = engine
            .create_headless_view(Bounds::new(0, 0, 1280, 800))
            .expect("headless view");
        let before = cascades_for_test();
        engine.load_html(id, &page).expect("load_html");
        cascades_for_test() - before
    };
    let items = "<span class=c>i</span>".repeat(300);
    let with = cascades_for(&format!("<div id=h>{items}</div>"));
    let without = cascades_for("<div id=h></div>");
    assert!(
        with < without + 30,
        "a hidden subtree nobody reads was styled: {with} cascades with it, {without} without"
    );
}

/// #1670 R1 (stale styles): a write above a hidden element changes what it
/// reads, on the next read. Chrome for Testing 148.0.7778.216 on this page:
/// `#deep` rgb(1, 2, 3), then rgb(7, 8, 9) after the inline color write on
/// `#hidden`; after `#hflex` is set to `display: none`, it reads `none` and
/// `#deep`, no longer a flex item, `inline`. Run by the headless engine suite.
#[test]
fn a_hidden_elements_style_follows_a_write_above_it() {
    let (mut e, id) = loaded_hidden();
    assert_reads(&mut e, id, &[("deep", "color", "rgb(1, 2, 3)"), ("hib", "display", "inline-block")]);
    eval(&mut e, id, "document.getElementById('hidden').style.color = 'rgb(7, 8, 9)'");
    assert_reads(&mut e, id, &[("deep", "color", "rgb(7, 8, 9)"), ("inhidden", "color", "rgb(7, 8, 9)")]);
    // `#deep` was a flex item (blockified); under a `display: none` parent it is a span again.
    eval(&mut e, id, "document.getElementById('hflex').style.display = 'none'");
    assert_reads(&mut e, id, &[("hflex", "display", "none"), ("deep", "display", "inline")]);
}

/// #1670 R1 HOLD: a write to an element INSIDE a hidden subtree, read back
/// in the same task. Such writes were "unseen" (LAT7: no box to change), so
/// the read forced no build and returned the style published before the
/// write. Chrome for Testing 148.0.7778.216, each line one task after a
/// layout read: `inline -> block`, `rgb(1, 2, 3) -> rgb(4, 5, 6)`,
/// `block absolute` (an absolutely positioned inline-block blockifies), and
/// `block` (a grid container's span child blockifies). Run by the headless
/// engine suite.
#[test]
fn a_write_inside_a_hidden_subtree_is_read_back_in_the_same_task() {
    let (mut e, id) = loaded_hidden();
    assert_reads(&mut e, id, &[("deep", "color", "rgb(1, 2, 3)")]);
    let got = |e: &mut Engine, script: &str| eval(e, id, &format!("document.body.offsetHeight; {script}"));
    assert_eq!(
        got(&mut e, "var x = document.getElementById('inhidden'), b = getComputedStyle(x).display; x.style.display = 'block'; b + ' -> ' + getComputedStyle(x).display"),
        "inline -> block"
    );
    assert_eq!(
        got(&mut e, "var x = document.getElementById('deep'), b = getComputedStyle(x).color; x.className = 'ad'; b + ' -> ' + getComputedStyle(x).color"),
        "rgb(1, 2, 3) -> rgb(4, 5, 6)"
    );
    assert_eq!(
        got(&mut e, "var x = document.getElementById('hib'); x.style.position = 'absolute'; getComputedStyle(x).display + ' ' + getComputedStyle(x).position"),
        "block absolute"
    );
    assert_eq!(
        got(&mut e, "document.getElementById('hflex').style.display = 'grid'; getComputedStyle(document.getElementById('deep')).display"),
        "block"
    );
}

/// #1670 delta R1 (review 6201077224): a restyle build that does not walk
/// the hidden subtrees must not leave notes from an earlier walk behind.
/// Two visible-only writes after the first hidden read, then a write inside
/// the hidden subtree and a read in one task: Chrome for Testing
/// 148.0.7778.216 reads the new style (the same `rgb(1, 2, 3) -> rgb(4, 5,
/// 6)` rule as the test above). Each `eval` is one task. Run by the headless
/// engine suite.
#[test]
fn visible_restyles_after_a_hidden_read_leave_no_stale_hidden_style() {
    let page = HIDDEN_PAGE
        .replace(".ad { color: rgb(4, 5, 6) }", ".ad { color: rgb(4, 5, 6) } .x { color: rgb(7, 8, 9) } .y { color: rgb(10, 11, 12) }")
        .replace("<div id=\"hidden\">", "<p id=\"vis\">v</p><div id=\"hidden\">");
    assert!(page.contains("<p id=\"vis\">") && page.contains(".y {"), "fixture edits did not apply");
    let mut e = Engine::new(EngineConfig::default()).expect("engine");
    let id = e.create_headless_view(Bounds::new(0, 0, 1280, 800)).expect("headless view");
    e.load_html(id, &page).expect("load_html");
    assert_reads(&mut e, id, &[("deep", "color", "rgb(1, 2, 3)")]);
    eval(&mut e, id, "document.getElementById('vis').className = 'x'; 0");
    eval(&mut e, id, "document.getElementById('vis').className = 'y'; 0");
    assert_eq!(
        eval(&mut e, id, "document.body.offsetHeight; var x = document.getElementById('deep'); x.className = 'ad'; getComputedStyle(x).color"),
        "rgb(4, 5, 6)"
    );
}

/// #1670 delta R1 cost (review 6201317834): on a page with 300 visible and
/// 300 hidden elements, a loop of "read a hidden style, write a visible
/// class, write it again" (no layout read between) must not run a
/// whole-page walking build per step. (With a layout read after each write
/// every head pays ~1,530: not this test.)
/// At ac8971865 a round cost ~1,230 cascades (two 613-cascade walks);
/// c379d288f cost ~10. Each `eval` is one task. Run by the headless engine
/// suite.
#[test]
fn a_hidden_read_between_visible_writes_walks_no_whole_page_per_write() {
    let mut page = String::from("<!doctype html><html><head><style>#hidden { display: none; color: rgb(1, 2, 3) } .x { color: rgb(7, 8, 9) } .y { color: rgb(10, 11, 12) }</style></head><body><p id=\"vis\">v</p>");
    for i in 0..300 {
        page.push_str(&format!("<div class=\"v{i}\">v</div>"));
    }
    page.push_str("<div id=\"hidden\">");
    for i in 0..300 {
        page.push_str(&format!("<span class=\"h{i}\">h</span>"));
    }
    page.push_str("<span id=\"deep\">z</span></div></body></html>");
    let mut e = Engine::new(EngineConfig::default()).expect("engine");
    let id = e.create_headless_view(Bounds::new(0, 0, 1280, 800)).expect("headless view");
    e.load_html(id, &page).expect("load_html");
    let round = |e: &mut Engine| {
        assert_eq!(eval(e, id, "getComputedStyle(document.getElementById('deep')).color"), "rgb(1, 2, 3)");
        eval(e, id, "document.getElementById('vis').className = 'x'; 0");
        eval(e, id, "document.getElementById('vis').className = 'y'; 0");
    };
    round(&mut e);
    let before = cascades_for_test();
    for _ in 0..3 {
        round(&mut e);
    }
    let per_round = (cascades_for_test() - before) / 3;
    assert!(per_round < 200, "a hidden read between visible writes ran {per_round} cascades a round (a whole-page walk is ~600)");
}

/// #1670 cost: an element the hidden walk never styles (a `<style>` in
/// `<head>`, a `<script>` under `display: none`) does not force a build per
/// read. On yahoo that loop forced 127 builds a run (develop: 8). Chrome
/// for Testing 148.0.7778.216 reads `none` for both. Run by the headless
/// engine suite.
#[test]
fn reads_of_elements_no_build_styles_force_no_builds() {
    let (mut e, id) = loaded_hidden();
    eval(&mut e, id, "var sc = document.createElement('script'); document.getElementById('hidden').appendChild(sc); 0");
    assert_reads(&mut e, id, &[("deep", "color", "rgb(1, 2, 3)")]);
    let before = cascades_for_test();
    let got = eval(
        &mut e,
        id,
        "var st = document.querySelector('head style'), out = []; \
         for (var i = 0; i < 20; i++) { out.push(getComputedStyle(st).display, getComputedStyle(sc).display); } \
         out.slice(0, 2).join(' ')",
    );
    let cascades = cascades_for_test() - before;
    assert_eq!(got, "none none");
    assert!(cascades < 10, "40 reads of unstyled metadata ran {cascades} cascades");
}
