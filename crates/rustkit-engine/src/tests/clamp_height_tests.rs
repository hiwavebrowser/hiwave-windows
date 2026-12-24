//! `height` given by a comparison function (`min()`, `max()`, `clamp()`).
//!
//! perplexity's spacer `md:h-[clamp(10rem,calc(60vh-10rem),40vh)]` laid out
//! at its content height, as if the declaration were `auto` (an empty spacer
//! stayed 0 tall). Chrome 148 at 1280x800 gives it 320px. Each row below
//! isolates one piece of that value; the viewport is 800x600, so 60vh = 360,
//! 40vh = 240, 10rem = 160 and calc(60vh - 10rem) = 200.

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

fn laid_out(body: &str) -> LayoutBox {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let html = format!(r#"<!doctype html><html><body style="margin: 0">{body}</body></html>"#);
    let d = Document::parse_html(&html).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    root.set_viewport(800.0, 600.0);
    root.layout_with_collapse(
        &Dimensions {
            content: Rect::new(0.0, 0.0, 800.0, 0.0),
            ..Default::default()
        },
        &mut rustkit_layout::MarginCollapseContext::new(),
        &mut rustkit_layout::FloatContext::new(),
    );
    root
}

fn heights_wrong(rows: &[(&str, &str, f32)]) -> Vec<String> {
    let body: String = rows
        .iter()
        .map(|(id, height, _)| format!(r#"<div id="{id}" style="height: {height}">x</div>"#))
        .collect();
    let root = laid_out(&body);
    rows.iter()
        .filter_map(|(id, height, want)| {
            let b = by_id(&root, id).unwrap_or_else(|| panic!("#{id} has no box"));
            let got = b.dimensions.content.height;
            ((got - want).abs() > 0.5).then(|| format!("height: {height} -> {got}, want {want}"))
        })
        .collect()
}

/// The pieces that already worked on their own: the split's control rows.
#[test]
fn units_and_calc_heights_resolve() {
    let wrong = heights_wrong(&[
        ("vh", "60vh", 360.0),
        ("rem", "10rem", 160.0),
        ("calc", "calc(60vh - 10rem)", 200.0),
    ]);
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn clamp_min_and_max_heights_resolve() {
    let wrong = heights_wrong(&[
        ("clamp-px", "clamp(160px, 200px, 240px)", 200.0),
        ("clamp-units", "clamp(10rem, 200px, 40vh)", 200.0),
        ("clamp-calc-px", "clamp(160px, calc(360px - 160px), 240px)", 200.0),
        ("clamp-calc", "clamp(10rem, calc(60vh - 10rem), 40vh)", 200.0),
        ("clamp-low", "clamp(10rem, calc(20vh - 10rem), 40vh)", 160.0),
        ("clamp-high", "clamp(10rem, calc(100vh - 10rem), 40vh)", 240.0),
        ("min", "min(50vh, 100px)", 100.0),
        ("max", "max(50vh, 100px)", 300.0),
    ]);
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The perplexity shape: an empty spacer, no content to fall back on.
#[test]
fn an_empty_clamp_height_spacer_is_not_zero() {
    let root = laid_out(
        r#"<div id="spacer" style="height: clamp(10rem, calc(60vh - 10rem), 40vh)"></div><div id="after">x</div>"#,
    );
    let spacer = by_id(&root, "spacer").expect("spacer box");
    assert_eq!(spacer.dimensions.content.height, 200.0);
    let after = by_id(&root, "after").expect("after box");
    assert_eq!(after.dimensions.content.y, 200.0);
}

/// A percentage inside the function against an auto-height parent: the
/// percentage has no definite base, so Chrome treats the whole height as
/// `auto` (css-sizing-3 §5.2.1: "behaves as auto"). Content height stands.
#[test]
fn a_clamp_height_with_a_percentage_in_an_auto_parent_is_auto() {
    let root = laid_out(
        r#"<div><div id="p" style="height: clamp(10px, 50%, 300px); line-height: 18px">x</div></div>"#,
    );
    let p = by_id(&root, "p").expect("p box");
    assert_eq!(p.dimensions.content.height, 18.0);
}

/// A clamp() height without a percentage is definite, so it is the base a
/// child's percentage height resolves against.
#[test]
fn a_clamp_height_is_a_definite_base_for_a_percentage_child() {
    let root = laid_out(
        r#"<div style="height: clamp(10rem, calc(60vh - 10rem), 40vh)"><div id="half" style="height: 50%"></div></div>"#,
    );
    let half = by_id(&root, "half").expect("half box");
    assert_eq!(half.dimensions.content.height, 100.0);
}

/// Loads `body` in a 1280x800 headless view (ZeuzGb's fixture size) and
/// returns what `script` evaluates to.
fn read_at_1280x800(body: &str, script: &str) -> String {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 1280, height: 800 })
        .expect("view");
    let html = format!(r#"<!doctype html><html><body style="margin: 0">{body}</body></html>"#);
    engine.load_html(view, &html).expect("load");
    engine.execute_script(view, script).expect("js")
}

/// `rect.top` / `rect.height` and the computed height of each id, joined.
fn geometry(ids: &[&str]) -> String {
    let list = ids.iter().map(|i| format!("'{i}'")).collect::<Vec<_>>().join(",");
    format!(
        "[{list}].map(function (i) {{ var e = document.getElementById(i), r = e.getBoundingClientRect(); \
         return i + ' ' + r.top + ' ' + r.width + 'x' + r.height + ' ' + getComputedStyle(e).height; }}).join(' | ')"
    )
}

/// Tailwind's minified arbitrary value: the middle argument is bare
/// arithmetic, no calc() around it. css-values-4 makes every min()/max()/
/// clamp() argument a calc-sum, so `60vh - 10rem` is valid there. At
/// 1280x800 that is 480 - 160 = 320, inside [160, 320]. Chrome 148: the
/// spacer is 320 tall in block flow and as a column flex item, and
/// getComputedStyle reads 320px. HiWave dropped the declaration (0 tall).
#[test]
fn bare_arithmetic_in_clamp_is_the_perplexity_spacer_height() {
    let got = read_at_1280x800(
        r#"<div id="block" style="height: clamp(10rem,60vh - 10rem,40vh)"></div>
        <div style="display: flex; flex-direction: column">
          <div id="item" style="height: clamp(10rem,60vh - 10rem,40vh)"></div>
        </div>
        <div id="after" style="height: 10px"></div>"#,
        &geometry(&["block", "item", "after"]),
    );
    assert_eq!(
        got,
        r#"String("block 0 1280x320 320px | item 320 1280x320 320px | after 640 1280x10 10px")"#
    );
}

/// The same bare arithmetic in `width`: Chrome 148 gives 640 - 440 = 200;
/// HiWave dropped it and the block filled the 1280px line.
#[test]
fn bare_arithmetic_in_clamp_width() {
    let got = read_at_1280x800(
        r#"<div id="w" style="width: clamp(100px, 50vw - 440px, 300px); height: 10px"></div>"#,
        &geometry(&["w"]),
    );
    assert_eq!(got, r#"String("w 0 200x10 10px")"#);
}

/// clamp() in `margin-top`, plain arguments and bare arithmetic: Chrome
/// 148 puts the box's top at the margin (320 for both).
#[test]
fn clamp_margin_top_moves_the_box() {
    let got = read_at_1280x800(
        r#"<div id="plain" style="margin-top: clamp(100px, 320px, 400px); height: 10px"></div>
        <div id="bare" style="margin-top: clamp(10rem,60vh - 10rem,40vh); height: 10px"></div>"#,
        &geometry(&["plain", "bare"]),
    );
    assert_eq!(
        got,
        r#"String("plain 320 1280x10 10px | bare 650 1280x10 10px")"#
    );
}

/// A math function nested in calc(): `calc(min(100px, 50vw) + 10px)` is
/// 110 (Chrome 148); HiWave read 20.
#[test]
fn a_math_function_nested_in_calc() {
    let got = read_at_1280x800(
        r#"<div id="n" style="height: calc(min(100px, 50vw) + 10px)"></div>
        <div id="k" style="height: calc(2 * clamp(10px, 5vw, 30px) - 5px)"></div>"#,
        &geometry(&["n", "k"]),
    );
    assert_eq!(got, r#"String("n 0 1280x110 110px | k 110 1280x55 55px")"#);
}

/// github.com's home page, its declarations minimized (Primer Brand). Both
/// reach a math function through a custom property, so the function lands
/// nested in a calc(): `--home-grid-gutter` is a clamp() whose middle
/// argument divides a calc(), used in `calc(100% - 2 * var(--home-grid-gutter))`;
/// `--brand-borderWidth-thin` is `max(1px, .0625rem)`, used in
/// `calc(var(--heroMediaWidth) - var(--brand-borderWidth-thin) * 2)`.
/// Chrome 148 at 1280x800: the gutter box is 1024 wide at x 128, the media
/// box 542 wide, the border 1px. HiWave dropped both calc()s (1280 wide):
/// github's hero grid filled the page and its hero video sized to 0.
#[test]
fn github_math_functions_through_custom_properties() {
    let got = read_at_1280x800(
        r#"<style>
        :root { --base-size-20: 1.25rem; --base-size-128: 8rem;
          --brand-borderWidth-thin: max(1px, .0625rem);
          --home-grid-gutter: clamp(var(--base-size-20), calc((100vw - 768px) / 4), var(--base-size-128)) }
        #gutter { width: calc(100% - 2 * var(--home-grid-gutter)); margin-inline: auto; height: 10px }
        #media { --heroMediaWidth: 34rem; inline-size: calc(var(--heroMediaWidth) - var(--brand-borderWidth-thin) * 2); height: 10px }
        #border { border: var(--brand-borderWidth-thin) solid; height: 10px }
        </style><div id="gutter"></div><div id="media"></div><div id="border"></div>"#,
        "['gutter', 'media', 'border'].map(function (i) { var e = document.getElementById(i), \
         r = e.getBoundingClientRect(); return i + ' ' + r.left + ' ' + r.width + 'x' + r.height + ' ' \
         + getComputedStyle(e).width; }).join(' | ')",
    );
    assert_eq!(
        got,
        r#"String("gutter 128 1024x10 1024px | media 0 542x10 542px | border 0 1280x12 1278px")"#
    );
}
