//! GRID-SPARSE-STEP1 (#1737 R1 nit): CSS Grid 1 §8.5 step 1 places the items locked to a row
//! (a definite row, an auto column) in order, and in sparse flow each goes after the items step 1
//! already put in that row, not into the first free column. They differ when a hole is left before
//! an earlier step-1 item: on a 4-column grid with `x` at column 2, `a` (row 1, span 2) takes
//! columns 3-4, and `b` (row 1) goes to the implicit column 5, not the hole at column 1. Dense flow
//! fills the hole. Chrome 148.0.7778.216: sparse `x@50 a@100 b@200`, dense `b@0`.

use super::*;

fn lefts(flow: &str) -> String {
    let html = format!(
        "<style>body{{margin:0}}#g{{display:grid;grid-template-columns:repeat(4,50px);grid-auto-columns:50px;grid-auto-flow:{flow}}}\
         #g>div{{height:20px}}</style><div id=g><div id=x style=\"grid-row:1;grid-column:2\">x</div>\
         <div id=a style=\"grid-row:1;grid-column:span 2\">a</div><div id=b style=\"grid-row:1\">b</div></div>"
    );
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 800, 600)).expect("headless view");
    engine.load_html(id, &html).expect("load_html");
    let value = engine
        .execute_script(
            id,
            "Array.prototype.map.call(document.querySelectorAll('#g>div'), function (d) { return d.id + '@' + d.offsetLeft + ',' + d.offsetTop; }).join(' ')",
        )
        .expect("script");
    value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string()
}

#[test]
fn a_row_locked_item_goes_after_the_earlier_ones_in_sparse_flow() {
    assert_eq!(lefts("row"), "x@50,0 a@100,0 b@200,0");
}

#[test]
fn dense_flow_fills_the_hole() {
    assert_eq!(lefts("row dense"), "x@50,0 a@100,0 b@0,0");
}

/// Column flow with a definite row and an auto column (github's DataMarquee track: `grid-auto-flow:
/// column`, each block `grid-row: 1 / span 2`): once the existing columns are full, an item
/// starts the next implicit column. The column search ran on to its safety limit there and put
/// the item ~1000 columns to the right. Chrome 148.0.7778.216: `a@0 b@100 c@160 d@260` for both
/// `grid-row: 1 / span 2` and `grid-row: 1`.
#[test]
fn column_flow_items_with_a_definite_row_take_the_next_columns() {
    for li in ["grid-row:1/span 2", "grid-row:1"] {
        let html = format!(
            "<style>body{{margin:0}}ul{{display:grid;grid-auto-flow:column;width:max-content;margin:0;padding:0;list-style:none}}\
             li{{{li};width:100px;height:10px}}li:nth-child(2){{width:60px}}</style>\
             <ul><li id=a></li><li id=b></li><li id=c></li><li id=d></li></ul>"
        );
        let mut engine = Engine::new(EngineConfig::default()).expect("engine");
        let id = engine.create_headless_view(Bounds::new(0, 0, 800, 600)).expect("headless view");
        engine.load_html(id, &html).expect("load_html");
        let value = engine
            .execute_script(
                id,
                "Array.prototype.map.call(document.querySelectorAll('li'), function (l) { return l.id + '@' + l.offsetLeft + ',' + l.offsetTop; }).join(' ')",
            )
            .expect("script");
        let got = value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string();
        assert_eq!(got, "a@0,0 b@100,0 c@160,0 d@260,0", "{li}");
    }
}

fn lefts_of(items: &str) -> String {
    let html = format!(
        "<style>body{{margin:0}}#g{{display:grid;grid-template-columns:repeat(4,50px);grid-auto-columns:50px}}\
         #g>div{{height:20px}}</style><div id=g>{items}</div>"
    );
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let id = engine.create_headless_view(Bounds::new(0, 0, 800, 600)).expect("headless view");
    engine.load_html(id, &html).expect("load_html");
    let value = engine
        .execute_script(
            id,
            "Array.prototype.map.call(document.querySelectorAll('#g>div'), function (d) { return d.id + '@' + d.offsetLeft + ',' + d.offsetTop; }).join(' ')",
        )
        .expect("script");
    value.strip_prefix("String(\"").and_then(|v| v.strip_suffix("\")")).unwrap_or(&value).to_string()
}

/// #1824 R1 nit 1: a row-locked item wider than the explicit columns, or one that runs past the
/// last of them from its start, still starts at the first column it fits from; the columns past
/// the end are implicit. The search skipped every start where the item ran past the last column,
/// so `grid-row:3; grid-column:span 5` on four columns landed at x=200. Chrome 148.0.7778.216:
/// `w@0,0`; `x@50,0 a@100,0`; `x@0,0 a@50,0 b@250,0`.
#[test]
fn a_row_locked_item_running_past_the_last_column_starts_where_it_fits() {
    assert_eq!(lefts_of("<div id=w style=\"grid-row:3;grid-column:span 5\">w</div>"), "w@0,0");
    assert_eq!(
        lefts_of("<div id=x style=\"grid-row:1;grid-column:2\">x</div><div id=a style=\"grid-row:1;grid-column:span 4\">a</div>"),
        "x@50,0 a@100,0"
    );
    assert_eq!(
        lefts_of(
            "<div id=x style=\"grid-row:1;grid-column:1\">x</div><div id=a style=\"grid-row:1;grid-column:span 4\">a</div>\
             <div id=b style=\"grid-row:1;grid-column:span 2\">b</div>"
        ),
        "x@0,0 a@50,0 b@250,0"
    );
}
