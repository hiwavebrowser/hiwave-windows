//! CH2.E19: `:hover`, `:active`, `:focus-within` and `:checked ~` on the
//! author rules that colour inline svg. The svg paint pass
//! (`cache_svg_paint_styles`) matched every rule against the DOM's own
//! attributes, with no pointer, focus or checkedness state, so
//! `button:hover svg path { fill: red }` never turned the icon red: the
//! RustKit chrome's toolbar icons kept their resting colour under the
//! pointer.
//!
//! Oracle (Chromium 143.0.7499.4, headless), on the page below: every path
//! is `rgb(0, 0, 0)` at rest; `#b1:hover` makes p1 `rgb(255, 0, 0)` and
//! leaving reverts it; focusing `#i` makes p2 `rgb(0, 128, 0)` and a blur
//! reverts it; checking `#cb` makes p3 `rgb(0, 0, 255)`; pressing `#b2`
//! makes p4 `rgb(255, 165, 0)`.
//!
//! A hover that changes only svg paint takes the pointer restyle's short
//! path (no layout), and paints what a full relayout paints.

use super::*;
use rustkit_layout::DisplayCommand;

const PAGE: &str = concat!(
    "<!doctype html><style>body{margin:0}",
    "button{display:block;width:60px;height:40px;padding:0;border:0;margin:0}",
    "svg path{fill:rgb(0,0,0)}",
    "#b1:hover svg path{fill:rgb(255,0,0)}",
    "#w:focus-within svg path{fill:rgb(0,128,0)}",
    "#cb:checked ~ label svg path{fill:rgb(0,0,255)}",
    "#b2:active svg path{fill:rgb(255,165,0)}",
    "</style>",
    "<button id=b1><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></button>",
    "<div id=w><input id=i><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></div>",
    "<input type=checkbox id=cb><label for=cb><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></label>",
    "<button id=b2><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></button>",
);

/// Inside `#b1`, and below everything.
const ON_B1: (f32, f32) = (30.0, 20.0);
const NOWHERE: (f32, f32) = (390.0, 290.0);

const BLACK: (u8, u8, u8) = (0, 0, 0);
const RED: (u8, u8, u8) = (255, 0, 0);
const GREEN: (u8, u8, u8) = (0, 128, 0);
const BLUE: (u8, u8, u8) = (0, 0, 255);
const ORANGE: (u8, u8, u8) = (255, 165, 0);

fn page(html: &str) -> (Engine, EngineViewId) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 400, height: 300 })
        .expect("view");
    engine.load_html(view, html).expect("load_html");
    (engine, view)
}

/// The fill colours the display list paints, in order, without the
/// page's own backgrounds: the svg paths' (each path a 20x20 square).
fn path_fills(engine: &Engine, view: EngineViewId) -> Vec<(u8, u8, u8)> {
    let list = engine.views[&view].display_list.as_ref().expect("a display list");
    let mut out = Vec::new();
    for c in &list.commands {
        let color = match c {
            DisplayCommand::FillPolygon { color, .. } => color,
            DisplayCommand::FillRect { color, rect } if rect.width == 20.0 && rect.height == 20.0 => color,
            DisplayCommand::SolidColor(color, rect) if rect.width == 20.0 && rect.height == 20.0 => color,
            _ => continue,
        };
        out.push((color.r, color.g, color.b));
    }
    out
}

fn skipped(engine: &Engine, view: EngineViewId) -> u32 {
    engine.relayout_stats(view).expect("view").layouts_skipped
}

fn list(engine: &Engine, view: EngineViewId) -> String {
    format!("{:?}", engine.views[&view].display_list.as_ref().expect("list").commands)
}

fn list_by_a_full_relayout(engine: &mut Engine, view: EngineViewId) -> String {
    engine.relayout(view).expect("relayout");
    list(engine, view)
}

#[test]
fn every_icon_is_black_at_rest() {
    let (engine, view) = page(PAGE);
    assert_eq!(path_fills(&engine, view), vec![BLACK; 4]);
}

/// `button:hover svg path`: red under the pointer, black again after.
#[test]
fn a_hover_rule_colours_the_icon_and_reverts() {
    let (mut engine, view) = page(PAGE);
    crate::hover_restyle_tests::hover(&mut engine, view, ON_B1);
    assert_eq!(path_fills(&engine, view), vec![RED, BLACK, BLACK, BLACK], "hovered");
    crate::hover_restyle_tests::hover(&mut engine, view, NOWHERE);
    assert_eq!(path_fills(&engine, view), vec![BLACK; 4], "left");
}

/// Only the custom property's selector mentions hover. Cached paint must
/// still follow that selector when the pointer enters and leaves.
#[test]
fn a_hovered_ancestor_changes_the_variable_used_by_a_paint_rule() {
    let html = PAGE.replace(
        "#b1:hover svg path{fill:rgb(255,0,0)}",
        "#b1:hover{--ink:red} #b1 svg path{fill:var(--ink,black)}",
    );
    let (mut engine, view) = page(&html);
    assert_eq!(path_fills(&engine, view), vec![BLACK; 4]);
    crate::hover_restyle_tests::hover(&mut engine, view, ON_B1);
    assert_eq!(path_fills(&engine, view), vec![RED, BLACK, BLACK, BLACK]);
    crate::hover_restyle_tests::hover(&mut engine, view, NOWHERE);
    assert_eq!(path_fills(&engine, view), vec![BLACK; 4]);
}

/// The hover that changes only the icon's colour is a paint-only restyle:
/// the layout is skipped (no miss to a full relayout), and the frame is
/// the one a full relayout paints.
#[test]
fn an_icon_hover_takes_the_short_restyle_path() {
    let (mut engine, view) = page(PAGE);
    let skip0 = skipped(&engine, view);
    crate::hover_restyle_tests::hover(&mut engine, view, ON_B1);
    assert_eq!(path_fills(&engine, view)[0], RED, "the hover coloured the icon");
    assert_eq!(skipped(&engine, view), skip0 + 1, "the hover skipped layout");
    let painted = list(&engine, view);
    assert_eq!(painted, list_by_a_full_relayout(&mut engine, view));
    let skip1 = skipped(&engine, view);
    crate::hover_restyle_tests::hover(&mut engine, view, NOWHERE);
    assert_eq!(skipped(&engine, view), skip1 + 1, "leaving skipped layout");
    let painted = list(&engine, view);
    assert_eq!(painted, list_by_a_full_relayout(&mut engine, view));
}

/// `:focus-within svg path`: green while the input has focus.
#[test]
fn a_focus_within_rule_colours_the_icon() {
    let (mut engine, view) = page(PAGE);
    engine.execute_script(view, "document.getElementById('i').focus()").unwrap();
    engine.relayout(view).expect("relayout");
    assert_eq!(path_fills(&engine, view), vec![BLACK, GREEN, BLACK, BLACK], "focused");
    engine.execute_script(view, "document.getElementById('i').blur()").unwrap();
    engine.relayout(view).expect("relayout");
    assert_eq!(path_fills(&engine, view), vec![BLACK; 4], "blurred");
}

/// `:checked ~ label svg path`: blue once the box is checked by script.
#[test]
fn a_checked_sibling_rule_colours_the_icon() {
    let (mut engine, view) = page(PAGE);
    engine.execute_script(view, "document.getElementById('cb').checked = true").unwrap();
    engine.relayout(view).expect("relayout");
    assert_eq!(path_fills(&engine, view), vec![BLACK, BLACK, BLUE, BLACK]);
}

/// `:active svg path`: orange while the button is pressed.
#[test]
fn an_active_rule_colours_the_icon_while_pressed() {
    let (mut engine, view) = page(PAGE);
    let at = {
        // #b2 is the last block: below the label's line.
        let layout = engine.views[&view].layout.clone().expect("layout");
        fn find(b: &LayoutBox, tag: &str, id: &str) -> Option<(f32, f32)> {
            if b.identity.as_ref().is_some_and(|i| i.tag == tag && i.selector.ends_with(id)) {
                return Some((b.dimensions.content.x + 5.0, b.dimensions.content.y + 5.0));
            }
            b.children.iter().find_map(|c| find(c, tag, id))
        }
        find(&layout, "button", "#b2").expect("the second button")
    };
    engine.mouse_move_at_point(view, at.0, at.1);
    engine.mouse_down_at_point(view, at.0, at.1);
    assert_eq!(path_fills(&engine, view), vec![BLACK, BLACK, BLACK, ORANGE], "pressed");
    engine.click_at_point(view, at.0, at.1);
}

/// HOVER-FULL-REBUILD: the svg paint map of a page whose paint rules read
/// siblings (`:checked ~`, so no per-element memo) was recomputed for
/// every svg element of the page on each hover, three times per pointer
/// restyle (the pre-pass and the two restyle builds): 55 ms a time on
/// ebay's 79 icons and 311 paint rules. With the DOM unchanged, only the
/// elements under one whose state marks changed (or under a later sibling
/// of one, for `~` and `+`) can take another paint.
#[test]
fn a_hover_recomputes_the_paint_of_the_icons_under_the_hovered_element_only() {
    let icons: String = (0..30)
        .map(|_| "<span><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></span>")
        .collect();
    // The body fills the view, so the pointer stays in it (and in the
    // root) as on a real page: only #b1 gains and loses the hover.
    let html = PAGE
        .replace("body{margin:0}", "body{margin:0;height:300px}")
        .replace("<button id=b2>", &format!("<div>{icons}</div><button id=b2>"));
    let (mut engine, view) = page(&html);
    // Into the page once: the root and the body take the hover.
    crate::hover_restyle_tests::hover(&mut engine, view, ON_B1);
    crate::hover_restyle_tests::hover(&mut engine, view, NOWHERE);
    let computes = || SVG_PAINT_COMPUTES.with(std::cell::Cell::get);
    let before = computes();
    crate::hover_restyle_tests::hover(&mut engine, view, ON_B1);
    let on = computes() - before;
    assert_eq!(path_fills(&engine, view)[0], RED, "the hover coloured the icon");
    let before = computes();
    crate::hover_restyle_tests::hover(&mut engine, view, NOWHERE);
    let off = computes() - before;
    assert_eq!(path_fills(&engine, view), vec![BLACK; 34], "left");
    // #b1's svg and path, a few times over: not the page's 68 svg elements.
    assert!(on <= 12 && off <= 12, "svg paint computes per hover: on {on}, off {off}");
}

/// `#h:hover ~ div svg path` reaches an icon under a later sibling of the
/// hovered element, and `+` the next one only: those are computed again.
#[test]
fn a_sibling_hover_rule_colours_the_icon_under_a_later_sibling() {
    let html = concat!(
        "<!doctype html><style>body{margin:0}",
        "#h{height:40px}svg path{fill:rgb(0,0,0)}",
        "#h:hover ~ div svg path{fill:rgb(255,0,0)}",
        "#h:hover + p svg path{fill:rgb(0,0,255)}",
        "</style><div id=h></div>",
        "<p><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></p>",
        "<div><span><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></span></div>",
    );
    let (mut engine, view) = page(html);
    assert_eq!(path_fills(&engine, view), vec![BLACK, BLACK], "at rest");
    crate::hover_restyle_tests::hover(&mut engine, view, (30.0, 20.0));
    assert_eq!(path_fills(&engine, view), vec![BLUE, RED], "hovered");
    let painted = list(&engine, view);
    assert_eq!(painted, list_by_a_full_relayout(&mut engine, view));
    crate::hover_restyle_tests::hover(&mut engine, view, NOWHERE);
    assert_eq!(path_fills(&engine, view), vec![BLACK, BLACK], "left");
}

/// `:has(:hover)` reads state below the element: every icon is computed
/// again, and the one under the matching ancestor turns red.
#[test]
fn a_has_hover_rule_still_colours_the_icon() {
    let html = concat!(
        "<!doctype html><style>body{margin:0}",
        "#h{height:40px}svg path{fill:rgb(0,0,0)}",
        "section:has(#h:hover) svg path{fill:rgb(255,0,0)}",
        "</style><section><div id=h></div>",
        "<p><svg width=20 height=20><path d='M0 0H20V20H0Z'/></svg></p></section>",
    );
    let (mut engine, view) = page(html);
    assert_eq!(path_fills(&engine, view), vec![BLACK], "at rest");
    crate::hover_restyle_tests::hover(&mut engine, view, (30.0, 20.0));
    assert_eq!(path_fills(&engine, view), vec![RED], "hovered");
    crate::hover_restyle_tests::hover(&mut engine, view, NOWHERE);
    assert_eq!(path_fills(&engine, view), vec![BLACK], "left");
}
