//! CSS 2.1 §9.2.1.1: an inline box that contains an in-flow block-level box
//! is broken around it. The block sits in the block flow, at the full width
//! of the containing block and below the line before it; the inline's
//! content before and after it goes on lines of its own.
//!
//! RustKit kept such an inline whole whenever it also had line content
//! (an inline only of blocks was already reboxed as a block,
//! `rebox_culled_inline`), and the inline flow laid its block children out
//! side by side, each one a containing block's width to the right of the
//! last. reddit.com/r/claude wraps its whole page in an unstyled
//! `<devvit-wrapper>` (inline, shadow `<slot>`) whose first child is an
//! inline: the feed was laid out 10,240 px to the right of the viewport and
//! the page read as blank.
//!
//! Numbers: Chrome for Testing 148.0.7778.216 (mac-arm64),
//! `getBoundingClientRect` / `getClientRects` on the same markup, body
//! `margin:0; font:16px/20px sans-serif`, each case in a 400px-wide div.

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

fn all_of_node<'a>(b: &'a LayoutBox, node: usize, out: &mut Vec<&'a LayoutBox>) {
    if b.node_id == Some(node) {
        out.push(b);
    }
    for c in &b.children {
        all_of_node(c, node, out);
    }
}

fn laid_out(body: &str) -> LayoutBox {
    let html = format!(
        r#"<!doctype html><html><body style="margin:0;font:16px/20px sans-serif">{body}</body></html>"#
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

fn rect(root: &LayoutBox, id: &str) -> (f32, f32, f32, f32) {
    let b = by_id(root, id).unwrap_or_else(|| panic!("#{id} has no box"));
    let r = b.dimensions.border_box();
    (r.x, r.y, r.width, r.height)
}

/// `<span><b>a</b><div/><div/></span>`. Chrome: a1 0,20 400x50; a2 0,70
/// 400x50; the wrapper 120 tall (no line after the last block: the piece
/// there is empty).
#[test]
fn blocks_in_an_inline_with_line_content_stack_below_the_line() {
    let root = laid_out(
        r#"<div id="w1" style="width:400px"><span id="s1"><b>a</b><div id="a1" style="height:50px"></div><div id="a2" style="height:50px"></div></span></div>"#,
    );
    assert_eq!(rect(&root, "a1"), (0.0, 20.0, 400.0, 50.0));
    assert_eq!(rect(&root, "a2"), (0.0, 70.0, 400.0, 50.0));
    assert_eq!(rect(&root, "w1").3, 120.0);
}

/// The reddit shape: an unstyled custom element (inline) with a shadow root
/// that only slots its children, the first of them an inline. Chrome: b1
/// 0,20 400x50; b2 0,70 400x50; wrapper 120 tall.
#[test]
fn blocks_slotted_into_an_inline_shadow_host_stack() {
    let root = laid_out(
        r#"<div id="w2" style="width:400px"><x-w id="h2"><template shadowrootmode="open"><slot></slot></template><x-a>a</x-a><div id="b1" style="height:50px"></div><div id="b2" style="height:50px"></div></x-w></div>"#,
    );
    assert_eq!(rect(&root, "b1"), (0.0, 20.0, 400.0, 50.0));
    assert_eq!(rect(&root, "b2"), (0.0, 70.0, 400.0, 50.0));
    assert_eq!(rect(&root, "w2").3, 120.0);
}

/// A block two inlines deep breaks both: `<span><span>a<div/></span>tail</span>`.
/// Chrome: c1 0,20 400x50; "tail" on the line after it (y 71, the 18px
/// glyph box on a 20px line); wrapper 90 tall.
#[test]
fn a_block_in_a_nested_inline_breaks_every_inline_around_it() {
    let root = laid_out(
        r#"<div id="w3" style="width:400px"><span id="o3"><span id="i3"><b>a</b><div id="c1" style="height:50px"></div></span><b id="t3">tail</b></span></div>"#,
    );
    assert_eq!(rect(&root, "c1"), (0.0, 20.0, 400.0, 50.0));
    let (tx, ty, _, _) = rect(&root, "t3");
    assert_eq!(tx, 0.0, "tail starts its own line");
    assert!(
        (70.0..=72.0).contains(&ty),
        "tail on the line below the block, got y={ty}"
    );
    assert_eq!(rect(&root, "w3").3, 90.0);
}

/// A styled inline split around a block: its inline-start edge (border and
/// padding) is on the first piece only, its inline-end edge on the last
/// only. Chrome: "a" at x=7 (2px border + 5px padding); the block 0,20
/// 400x50; "b" at x=0 on the line after; fragments 15.91 (2+5+8.91, no
/// end edge) and 16.78 (9.78+5+2, no start edge) wide.
#[test]
fn a_styled_inline_split_around_a_block_keeps_each_edge_on_one_piece() {
    let root = laid_out(
        r#"<div id="w4" style="width:400px"><span id="s4" style="border:2px solid red;padding:0 5px"><b id="p4">a</b><div id="d1" style="height:50px"></div><b id="q4">b</b></span></div>"#,
    );
    assert_eq!(rect(&root, "p4").0, 7.0, "first piece keeps the start edge");
    assert_eq!(rect(&root, "d1"), (0.0, 20.0, 400.0, 50.0));
    let (qx, qy, _, _) = rect(&root, "q4");
    assert_eq!(qx, 0.0, "the last piece has no start edge");
    assert!(
        (70.0..=72.0).contains(&qy),
        "b on the line below the block, got y={qy}"
    );
    assert_eq!(rect(&root, "w4").3, 90.0);

    let node = by_id(&root, "s4").and_then(|b| b.node_id).expect("s4 node");
    let mut pieces = Vec::new();
    all_of_node(&root, node, &mut pieces);
    let inline_pieces: Vec<_> = pieces
        .iter()
        .filter(|p| matches!(p.box_type, BoxType::Inline))
        .collect();
    assert_eq!(
        inline_pieces.len(),
        2,
        "one piece before the block, one after"
    );
    let (first, last) = (&inline_pieces[0].dimensions, &inline_pieces[1].dimensions);
    assert_eq!((first.border.left, first.padding.left), (2.0, 5.0));
    assert_eq!((first.border.right, first.padding.right), (0.0, 0.0));
    assert_eq!((last.border.left, last.padding.left), (0.0, 0.0));
    assert_eq!((last.border.right, last.padding.right), (2.0, 5.0));
    assert!(
        inline_pieces[0].identity.is_some(),
        "first piece keeps the identity"
    );
    assert!(
        inline_pieces[1].identity.is_none(),
        "continuations carry no identity"
    );
}

/// Text on both sides of an inline holding only a block: the inline is
/// reboxed as before (`rebox_culled_inline`) and nothing changes. Chrome:
/// e1 0,20 400x50; wrapper 90 tall.
#[test]
fn an_inline_of_only_a_block_between_text_is_unchanged() {
    let root = laid_out(
        r#"<div id="w5" style="width:400px">pre <span id="s5"><div id="e1" style="height:50px"></div></span> post</div>"#,
    );
    assert_eq!(rect(&root, "e1"), (0.0, 20.0, 400.0, 50.0));
    assert_eq!(rect(&root, "w5").3, 90.0);
}

/// The reddit shape as authored: indented markup, so whitespace-only text sits
/// between the blocks and around them. Whitespace collapses away and makes no
/// line (CSS Text 3 §4.1.1); an empty piece with only a background makes none
/// either. Chrome: f1 0,20 400x50; f2 0,70; wrapper 120 tall; g1 0,120 (no
/// line before it); g2 0,170; "tail" on the line after, wrapper 120 tall.
#[test]
fn whitespace_between_blocks_in_an_inline_makes_no_lines() {
    let root = laid_out(
        "<div id=\"w6\" style=\"width:400px\">\n  <x-w id=\"h6\">\n    <template shadowrootmode=\"open\">\n      <slot></slot>\n    </template>\n    <x-a>a</x-a>\n    <div id=\"f1\" style=\"height:50px\"></div>\n    <div id=\"f2\" style=\"height:50px\"></div>\n  </x-w>\n</div>\n<div id=\"w7\" style=\"width:400px\"><span id=\"s7\" style=\"background:#fde\"><div id=\"g1\" style=\"height:50px\"></div>\n  <div id=\"g2\" style=\"height:50px\"></div> </span>tail</div>",
    );
    assert_eq!(rect(&root, "f1"), (0.0, 20.0, 400.0, 50.0));
    assert_eq!(rect(&root, "f2"), (0.0, 70.0, 400.0, 50.0));
    assert_eq!(rect(&root, "w6").3, 120.0);
    assert_eq!(rect(&root, "g1"), (0.0, 120.0, 400.0, 50.0));
    assert_eq!(rect(&root, "g2"), (0.0, 170.0, 400.0, 50.0));
    assert_eq!(rect(&root, "w7").3, 120.0);
}
