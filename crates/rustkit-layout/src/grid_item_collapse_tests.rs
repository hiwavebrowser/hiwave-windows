//! WIKI-ABOVE-HEADING-24PX: an empty block in a grid item collapses its own
//! two margins into one, as in any block flow (CSS 2.1 §8.3.1).
//!
//! Wikipedia's vector-2022 skin puts `.vector-sitenotice-container` in the
//! page grid; it holds an empty `#siteNotice` with `margin: 24px 0`.
//! Chrome 148 makes the item 24 px tall; we made it 48, so every row below
//! (the title, the article) sat 24 px low. The grid re-stacks an item's
//! children itself (grid.rs) and banked the empty child's bottom margin
//! after its top margin was already spent, and a chain one wrapper deeper
//! lost the margins altogether (0). Chrome 148 (CfT 148.0.7778.216)
//! heights, one `display: grid` container each.

use super::*;

fn block(edit: &dyn Fn(&mut ComputedStyle), children: Vec<LayoutBox>) -> LayoutBox {
    let mut style = ComputedStyle::new();
    style.display = rustkit_css::Display::Block;
    edit(&mut style);
    let mut b = LayoutBox::new(BoxType::Block, style);
    b.children = children;
    b
}

fn margins(top: f32, bottom: f32) -> impl Fn(&mut ComputedStyle) {
    move |s| {
        s.margin_top = Length::Px(top);
        s.margin_bottom = Length::Px(bottom);
    }
}

fn height(px: f32) -> impl Fn(&mut ComputedStyle) {
    move |s| s.height = Length::Px(px)
}

/// The grid container's height with `item_children` in its one item.
fn grid_height(item_children: Vec<LayoutBox>) -> f32 {
    let item = block(&|_| {}, item_children);
    let grid = block(&|s| s.display = rustkit_css::Display::Grid, vec![item]);
    let mut root = block(&|_| {}, vec![grid]);
    let mut cb = Dimensions::default();
    cb.content.width = 800.0;
    root.layout_with_collapse(&cb, &mut MarginCollapseContext::new(), &mut FloatContext::new());
    root.children[0].dimensions.content.height
}

#[test]
fn an_empty_block_in_a_grid_item_collapses_its_margins_as_in_chrome() {
    let mut wrong = Vec::new();
    for (label, children, chrome) in [
        ("empty 24/24 (wikipedia #siteNotice)", vec![block(&margins(24.0, 24.0), vec![])], 24.0),
        ("empty 24/24 then a 10px block", vec![block(&margins(24.0, 24.0), vec![]), block(&height(10.0), vec![])], 34.0),
        ("empty 10/30", vec![block(&margins(10.0, 30.0), vec![])], 30.0),
        ("empty 24/24 inside a wrapper", vec![block(&|_| {}, vec![block(&margins(24.0, 24.0), vec![])])], 24.0),
        ("empty top 24 only", vec![block(&margins(24.0, 0.0), vec![])], 24.0),
    ] {
        let ours = grid_height(children);
        if (ours - chrome).abs() > 0.01 {
            wrong.push(format!("{label}: {ours}, Chrome {chrome}"));
        }
    }
    assert!(wrong.is_empty(), "grid item heights off Chrome:\n{}", wrong.join("\n"));
}

/// R1 nit: the same with a negative margin in the collapse (the most
/// positive plus the most negative), and with an empty block that clears a
/// float (it takes clearance, and the item holds the float). Chrome 148
/// heights.
#[test]
fn a_grid_item_collapses_negative_margins_and_holds_a_cleared_empty_block_as_in_chrome() {
    let float_left = || {
        let mut b = block(&|s| { s.float = Float::Left; s.width = Length::Px(10.0); s.height = Length::Px(50.0); }, vec![]);
        b.float = Float::Left;
        b
    };
    let cleared = || {
        let mut b = block(&|s| { s.clear = Clear::Both; s.margin_top = Length::Px(24.0); s.margin_bottom = Length::Px(24.0); }, vec![]);
        b.clear = Clear::Both;
        b
    };
    let mut wrong = Vec::new();
    for (label, children, chrome) in [
        ("empty -10/24", vec![block(&margins(-10.0, 24.0), vec![])], 14.0),
        ("empty 24/-10 then a 10px block", vec![block(&margins(24.0, -10.0), vec![]), block(&height(10.0), vec![])], 24.0),
        ("a float, then a cleared empty 24/24", vec![float_left(), cleared()], 50.0),
        ("a float, a cleared empty 24/24, a 10px block", vec![float_left(), cleared(), block(&height(10.0), vec![])], 60.0),
        ("a cleared empty 24/24, no float", vec![cleared()], 24.0),
    ] {
        let ours = grid_height(children);
        if (ours - chrome).abs() > 0.01 {
            wrong.push(format!("{label}: {ours}, Chrome {chrome}"));
        }
    }
    assert!(wrong.is_empty(), "grid item heights off Chrome:\n{}", wrong.join("\n"));
}
