//! A grid container whose `height` is a percentage of a containing block
//! with an indefinite height (an `auto`-height parent) has an `auto` height
//! (CSS 2.1 §10.5, css-sizing-3 §5.2.1): its rows are sized from their
//! content, as for `height: auto`. RustKit counted any non-`auto` height as
//! definite, so the rows were sized against the parent's provisional
//! height, which skipped the row repair an `auto`-height grid gets. The
//! content estimate for an item misses content two or more levels deep. A
//! `min-content` row with a 300px block three levels down was 12px (the
//! item's padding), and the next row took the rest. eBay's search cards
//! (`su-card-container`, `height: 100%`) drew each card's title block over
//! its photo.
//!
//! Numbers: Chrome for Testing 148.0.7778.216 (mac-arm64),
//! `getBoundingClientRect` on the same markup, body
//! `margin:0; font:16px/20px sans-serif`.

use super::*;
use rustkit_layout::{Dimensions, Rect};

fn by_id<'a>(b: &'a LayoutBox, id: &str) -> Option<&'a LayoutBox> {
    if b.identity
        .as_ref()
        .is_some_and(|i| i.selector == format!("#{id}"))
    {
        return Some(b);
    }
    b.children.iter().find_map(|c| by_id(c, id))
}

/// One grid, `height` as given, under a 300px-wide parent with the given
/// style: a `media` row (rows as given) whose item has 12px of bottom padding
/// and holds a 300px block, three levels down when `deep` (eBay's card) or
/// as its only child, then a one-line `content` row.
fn laid_out(parent: &str, height: &str, rows: &str, deep: bool) -> LayoutBox {
    let block = r#"<div style="height:300px;width:10px;background:red"></div>"#;
    let media = if deep {
        format!("<div><div>{block}</div></div>")
    } else {
        block.to_string()
    };
    let html = format!(
        r#"<!doctype html><html><body style="margin:0;font:16px/20px sans-serif"><div id="p" style="width:300px;{parent}"><div id="c" style="display:grid;grid-template:'media' {rows} 'content' {rows2} / minmax(120px,300px);width:100%;height:{height}"><div id="m" style="padding-bottom:12px;grid-area:media">{media}</div><div id="t" style="grid-area:content">Title</div></div></div></body></html>"#,
        rows2 = if rows == "auto" { "auto" } else { "" },
    );
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let d = Document::parse_html(&html).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    root.layout_with_collapse(
        &Dimensions {
            content: Rect::new(0.0, 0.0, 600.0, 0.0),
            ..Default::default()
        },
        &mut rustkit_layout::MarginCollapseContext::new(),
        &mut rustkit_layout::FloatContext::new(),
    );
    root
}

/// (y, height) of each of `#m`, `#t` and `#c`, border boxes.
fn rows(root: &LayoutBox) -> [(f32, f32); 3] {
    ["m", "t", "c"].map(|id| {
        let b = by_id(root, id).unwrap_or_else(|| panic!("#{id} has no box"));
        let r = b.dimensions.border_box();
        (r.y, r.height)
    })
}

/// Chrome: media row 312 (the nested 300 plus 12 padding), title row 20,
/// grid 332.
#[test]
fn a_percent_height_grid_in_an_auto_height_block_sizes_rows_from_content() {
    let root = laid_out("", "100%", "min-content", true);
    assert_eq!(rows(&root), [(0.0, 312.0), (312.0, 20.0), (0.0, 332.0)]);
}

/// The same grid as an item of an auto-height flex row: its percentage has
/// no definite base either. Chrome: 312 / 20 / 332.
#[test]
fn a_percent_height_grid_in_an_auto_height_flex_row_sizes_rows_from_content() {
    let root = laid_out("display:flex", "100%", "min-content", true);
    assert_eq!(rows(&root), [(0.0, 312.0), (312.0, 20.0), (0.0, 332.0)]);
}

/// `auto` rows: with an indefinite height there is no free space to
/// stretch them into. Chrome: 312 / 20 / 332.
#[test]
fn a_percent_height_grid_with_auto_rows_is_not_stretched_without_a_base() {
    let root = laid_out("", "100%", "auto", true);
    assert_eq!(rows(&root), [(0.0, 312.0), (312.0, 20.0), (0.0, 332.0)]);
}

/// A `calc()` with a percentage term is just as indefinite. Chrome: 312 /
/// 20 / 332.
#[test]
fn a_calc_percent_height_grid_in_an_auto_height_block_sizes_rows_from_content() {
    let root = laid_out("", "calc(100% - 10px)", "min-content", true);
    assert_eq!(rows(&root), [(0.0, 312.0), (312.0, 20.0), (0.0, 332.0)]);
}

/// Against a definite 400px parent the percentage resolves and the grid is
/// 400 tall: the `min-content` row keeps its content, the leftover goes to
/// the `auto` title row. Chrome: 312 / 88 / 400 (the same at either depth;
/// the block is one level down here because a definite grid's row estimate
/// still misses content nested deeper, a separate gap).
#[test]
fn a_percent_height_grid_in_a_definite_parent_keeps_its_height() {
    let root = laid_out("height:400px", "100%", "min-content", false);
    assert_eq!(rows(&root), [(0.0, 312.0), (312.0, 88.0), (0.0, 400.0)]);
}

/// Definite, with `auto` rows: `align-content: stretch` shares the 68px of
/// free space between both rows. Chrome: 346 / 54 / 400.
#[test]
fn a_percent_height_grid_in_a_definite_parent_stretches_auto_rows() {
    let root = laid_out("height:400px", "100%", "auto", false);
    assert_eq!(rows(&root), [(0.0, 346.0), (346.0, 54.0), (0.0, 400.0)]);
}
