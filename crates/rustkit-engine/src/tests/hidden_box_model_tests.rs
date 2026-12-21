//! REPLAY-DRAW-MEM: the margins, paddings and sizes `getComputedStyle` reads for an element
//! that is not rendered (`display: none`, or under a `display: none` ancestor). CSSOM §9 makes
//! the resolved value of those properties the used value only for a rendered element; for one
//! that is not, it is the computed value, and Chrome reads it so. The engine read the zero box
//! of the element's boxless note instead: every margin and padding `0px`.
//!
//! wordpress.com's logo marquee sums its items' `offsetWidth` and `margin-inline-end`, then
//! appends copies of the items until the sum passes the bar's width. Its mobile-only bar sits
//! under a breakpoint block that is `display: none` at desktop widths, in Chrome too, so every
//! `offsetWidth` is 0; Chrome still reads the gap as the margin, the sum is positive and the
//! loop stops at its first test. Here the sum was 0, `0 <= 0` held forever, and each step
//! copied a growing string (to 16 GB on the board80 replay).
//!
//! Expected values are Chrome for Testing 148.0.7778.216's, from
//! `tools/parity_oracle/hidden_box_model_log.mjs` (receipt
//! `docs/diagnostics/2026-12-11/hidden_box_model_cft148.json`). Geometry is not style: offset and
//! client sizes and the bounding rect stay 0. Run by the headless engine suite (CI and gate
//! stage 1).

use super::*;

const PAGE: &str = r#"<!doctype html><html><head><style>
    :root { --g: 32px }
    body { margin: 0 }
    .hide { display: none }
    .item { margin-inline-end: var(--g); padding: 4px 1em; width: 50px; height: 10px }
    .lit { margin: 20px 7px 3px 2em; font-size: 10px }
    #self { display: none; margin: 5px; padding: 6px }
    #setter { display: none; --g: 12px }
    #outer { display: none } #inner { display: none }
    </style></head><body>
    <div id="vis"><div id="vitem" class="item"></div></div>
    <div class="hide"><div><div id="bar"><div id="hitem" class="item"></div><div id="hlit" class="lit"></div></div></div></div>
    <div id="self"></div>
    <div id="setter"><div><div id="inherits" class="item"></div></div></div>
    <div id="outer"><div id="inner"><div id="nested" class="item"></div></div></div>
    <div class="hide"><div id="pct" style="margin: 10% auto 0 0; padding-left: 5%; width: 25%"></div></div>
    </body></html>"#;

fn loaded(page: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine
        .create_headless_view(Bounds::new(0, 0, 1280, 800))
        .expect("headless view");
    engine.load_html(id, page).expect("load_html");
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

/// Every `(element, property, expected)` reads as expected; failures are reported together.
fn assert_reads(engine: &mut Engine, id: EngineViewId, cases: &[(&str, &str, &str)]) {
    let mut wrong = Vec::new();
    for (element, property, expected) in cases {
        let got = eval(
            engine,
            id,
            &format!("getComputedStyle(document.getElementById('{element}')).getPropertyValue('{property}')"),
        );
        if got != *expected {
            wrong.push(format!("#{element} {property}: expected {expected:?}, engine {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} reads differ:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

#[test]
fn an_element_under_display_none_reads_its_computed_margins_and_paddings() {
    let (mut e, id) = loaded(PAGE);
    assert_reads(
        &mut e,
        id,
        &[
            // The same element shown, for comparison: used values.
            ("vitem", "margin-inline-end", "32px"),
            ("hitem", "margin-inline-end", "32px"),
            ("hitem", "margin-right", "32px"),
            ("hitem", "margin-left", "0px"),
            ("hitem", "padding-top", "4px"),
            ("hitem", "padding-left", "16px"),
            ("hitem", "width", "50px"),
            ("hitem", "height", "10px"),
            ("hlit", "margin-top", "20px"),
            ("hlit", "margin-right", "7px"),
            ("hlit", "margin-bottom", "3px"),
            ("hlit", "margin-left", "20px"),
            ("self", "margin-top", "5px"),
            ("self", "padding-right", "6px"),
            // A percentage stays one, and `auto` reads `auto`: the computed values.
            ("pct", "margin-top", "10%"),
            ("pct", "margin-right", "auto"),
            ("pct", "padding-left", "5%"),
            ("pct", "width", "25%"),
        ],
    );
}

#[test]
fn nested_display_none_and_an_inherited_var_read_computed_values() {
    let (mut e, id) = loaded(PAGE);
    assert_reads(
        &mut e,
        id,
        &[
            ("nested", "margin-inline-end", "32px"),
            ("nested", "padding-bottom", "4px"),
            // `--g` is set on the hidden ancestor and inherited two levels down.
            ("inherits", "margin-inline-end", "12px"),
            ("inherits", "margin-right", "12px"),
        ],
    );
}

#[test]
fn a_hidden_elements_geometry_stays_zero() {
    let (mut e, id) = loaded(PAGE);
    assert_eq!(
        eval(
            &mut e,
            id,
            "var x = document.getElementById('hitem'); [x.offsetWidth, x.offsetHeight, x.clientWidth, x.getBoundingClientRect().width, x.getBoundingClientRect().height].join(',')"
        ),
        "0,0,0,0,0"
    );
}

#[test]
fn a_hidden_elements_margin_follows_a_style_write() {
    let (mut e, id) = loaded(PAGE);
    assert_reads(&mut e, id, &[("hitem", "margin-inline-end", "32px")]);
    eval(&mut e, id, "document.documentElement.style.setProperty('--g', '40px'); 0");
    assert_reads(&mut e, id, &[("hitem", "margin-inline-end", "40px")]);
    eval(&mut e, id, "document.getElementById('hitem').style.marginRight = '9px'; 0");
    assert_reads(&mut e, id, &[("hitem", "margin-right", "9px")]);
}

/// The page's loop as wordpress.com ships it (minified names kept), run on a bar under a
/// hidden breakpoint block, with a cap the page does not have. Chrome sums the gaps (9 x 32px):
/// `(1 - 1.5) * 288 <= 0` lets one copy through and `(2 - 1.5) * 288 <= 0` ends the loop.
#[test]
fn the_logo_bar_loop_ends_under_a_hidden_breakpoint_block() {
    let page = PAGE.replace(
        "<div id=\"bar\"><div id=\"hitem\" class=\"item\"></div><div id=\"hlit\" class=\"lit\"></div></div>",
        &format!("<div id=\"bar\">{}</div>", "<div class=\"item\">l</div>".repeat(9)),
    );
    let (mut e, id) = loaded(&page);
    let script = "var bar = document.getElementById('bar'), n = bar.parentNode, i = n.offsetWidth, e = bar.innerHTML; \
        bar.innerHTML = e; \
        var r = Array.from(bar.children).reduce(function (t, el) { var cs = getComputedStyle(el, null); \
            return t + el.offsetWidth + (parseInt(cs.getPropertyValue('margin-inline-end'), 10) || 0); }, 0); \
        var s = e, o = 1; for (; (o - 1 - .5) * r <= i && o < 1000;) { s += e; o += 1; } \
        r + ' ' + i + ' ' + o";
    assert_eq!(eval(&mut e, id, script), "288 0 2");
}

/// The design condition (coordinator, REPLAY-DRAW-MEM): hidden subtrees are styled only when
/// script reads them. A page with a 300-element hidden subtree that reads one hidden margin per
/// round between visible class writes must not walk the whole page per write.
#[test]
fn a_hidden_margin_read_between_visible_writes_walks_no_whole_page_per_write() {
    let mut page = String::from(
        "<!doctype html><html><head><style>#hidden { display: none } .h { margin-inline-end: 6px } .x { color: rgb(7, 8, 9) } .y { color: rgb(10, 11, 12) }</style></head><body><p id=\"vis\">v</p>",
    );
    for i in 0..300 {
        page.push_str(&format!("<div class=\"v{i}\">v</div>"));
    }
    page.push_str("<div id=\"hidden\">");
    for _ in 0..300 {
        page.push_str("<span class=\"h\">h</span>");
    }
    page.push_str("<span id=\"deep\" class=\"h\">z</span></div></body></html>");
    let (mut e, id) = loaded(&page);
    let round = |e: &mut Engine| {
        assert_eq!(eval(e, id, "getComputedStyle(document.getElementById('deep')).marginRight"), "6px");
        eval(e, id, "document.getElementById('vis').className = 'x'; 0");
        eval(e, id, "document.getElementById('vis').className = 'y'; 0");
    };
    round(&mut e);
    let before = cascades_for_test();
    for _ in 0..3 {
        round(&mut e);
    }
    let per_round = (cascades_for_test() - before) / 3;
    assert!(per_round < 200, "a hidden margin read between visible writes ran {per_round} cascades a round (a whole-page walk is ~600)");
}

/// The oracle's FLOW page: flow-relative sides under rtl and vertical writing modes, border
/// widths, and a `display: contents` element.
const FLOW: &str = r#"<!doctype html><html><head><style>
    body { margin: 0 }
    .hide { display: none }
    #rtl { direction: rtl; margin-inline-end: 9px; padding-inline-start: 4px }
    #late { margin-inline-start: 7px; direction: rtl }
    #vrl { writing-mode: vertical-rl; margin-inline-end: 11px; margin-block-start: 6px }
    #vlr { writing-mode: vertical-lr; direction: rtl; margin-inline-start: 5px; padding-block-end: 2px }
    #bord { border: 3px solid; border-inline-end-width: 1px }
    #bw { border-width: 4px }
    #cts { display: contents; margin: 8px; padding: 3px; width: 40px }
    .a { direction: rtl; margin-inline-start: 8px }
    .a.b { direction: ltr }
    #vd { --d: rtl; direction: var(--d); margin-inline-start: 6px }
    .m { margin-inline-start: 20px }
    </style></head><body>
    <div class="hide"><div id="rtl"></div><div id="late"></div><div id="vrl"></div><div id="vlr"></div>
    <div dir="rtl"><div id="kid" style="padding-inline-end: 3px"></div></div>
    <div id="bord"></div><div id="bw"></div><div id="ab" class="a b"></div><div id="vd"></div></div>
    <div id="cts"></div>
    <div class="row"><p id="dl" class="m">a</p></div><div class="row" dir="rtl"><p id="dr" class="m">b</p></div>
    <div style="direction: rtl"><div id="vrtl" style="margin-inline-start: 10px; height: 5px"></div></div>
    </body></html>"#;

/// R1 HOLD on #1877: a flow-relative margin lands on the physical side the element's
/// `direction` and `writing-mode` give it, wherever `direction` sits in the rule, and a `dir`
/// attribute counts as `direction`. The head put rtl `margin-inline-end` on `margin-right`.
#[test]
fn a_hidden_rtl_or_vertical_elements_flow_relative_sides_land_on_chromes_physical_sides() {
    let (mut e, id) = loaded(FLOW);
    assert_reads(
        &mut e,
        id,
        &[
            ("rtl", "margin-inline-end", "9px"),
            ("rtl", "margin-left", "9px"),
            ("rtl", "margin-right", "0px"),
            ("rtl", "padding-right", "4px"),
            ("rtl", "padding-left", "0px"),
            ("rtl", "padding-inline-start", "4px"),
            ("late", "margin-right", "7px"),
            ("late", "margin-left", "0px"),
            ("vrl", "margin-bottom", "11px"),
            ("vrl", "margin-right", "6px"),
            ("vrl", "margin-top", "0px"),
            ("vrl", "margin-inline-end", "11px"),
            ("vrl", "margin-block-start", "6px"),
            ("vlr", "margin-bottom", "5px"),
            ("vlr", "margin-top", "0px"),
            ("vlr", "padding-right", "2px"),
            ("vlr", "margin-inline-start", "5px"),
            ("kid", "padding-left", "3px"),
            ("kid", "padding-right", "0px"),
        ],
    );
}

/// The same mapping for a rendered rtl element: `margin-inline-start` is its right margin.
#[test]
fn a_visible_rtl_elements_inline_start_margin_is_its_right_margin() {
    let (mut e, id) = loaded(FLOW);
    assert_reads(
        &mut e,
        id,
        &[("vrtl", "margin-right", "10px"), ("vrtl", "margin-left", "0px"), ("vrtl", "margin-inline-start", "10px")],
    );
}

/// A hidden element's border widths read their computed values (0 where no style is set), and
/// a `display: contents` element reads its computed box edges and width.
#[test]
fn hidden_border_widths_and_a_contents_elements_width_read_computed_values() {
    let (mut e, id) = loaded(FLOW);
    assert_reads(
        &mut e,
        id,
        &[
            ("bord", "border-top-width", "3px"),
            ("bord", "border-right-width", "1px"),
            ("bord", "border-left-width", "3px"),
            ("bord", "border-width", "3px 1px 3px 3px"),
            ("bw", "border-top-width", "0px"),
            ("cts", "margin-top", "8px"),
            ("cts", "padding-left", "3px"),
            ("cts", "width", "40px"),
        ],
    );
}

/// R2 FAIL on #1877: an element's flow is its final cascaded `direction`, not the one in effect
/// where the cascade meets a flow-relative property: `.a { direction: rtl; margin-inline-start:
/// 8px }` then `.a.b { direction: ltr }` puts the margin on the left. A `var()` direction counts.
#[test]
fn a_flow_relative_margin_maps_with_the_final_cascaded_direction() {
    let (mut e, id) = loaded(FLOW);
    assert_reads(
        &mut e,
        id,
        &[
            ("ab", "margin-left", "8px"),
            ("ab", "margin-right", "0px"),
            ("vd", "margin-right", "6px"),
            ("vd", "margin-left", "0px"),
        ],
    );
}

/// R1 on #1877: a visible child of a `dir="rtl"` parent (the attribute, not CSS) maps
/// `margin-inline-start` to its right margin, though an identical `dir`-less row came first
/// (style sharing must tell the two parents apart).
#[test]
fn a_visible_child_of_a_dir_rtl_parent_maps_inline_start_to_the_right() {
    let (mut e, id) = loaded(FLOW);
    assert_reads(
        &mut e,
        id,
        &[
            ("dl", "margin-left", "20px"),
            ("dr", "margin-right", "20px"),
            ("dr", "margin-left", "0px"),
            ("dr", "margin-inline-start", "20px"),
        ],
    );
}
