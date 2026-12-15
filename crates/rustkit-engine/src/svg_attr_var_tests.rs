//! SVG-ATTR-VAR: `var()` in an SVG presentation attribute
//! (`<rect fill="var(--c)">`) resolves against the element's custom
//! properties, as any declaration's does. github.com's hero background is
//! an inline svg `<rect fill="var(--brand-color-canvas-subtle)">`, the
//! variable set by a stylesheet rule on an HTML ancestor; RustKit handed
//! the raw `var(...)` to rustkit-svg, which painted the initial black over
//! the 1280x500 hero.
//!
//! A presentation attribute is the lowest author-level declaration (SVG 2
//! §6.8): an author rule still beats it. A `var()` that does not resolve
//! makes it invalid at computed-value time, i.e. `unset`: the parent's
//! value for an inherited property (`fill`), the initial value otherwise
//! (`stop-color` black).
//!
//! Every expected value is Chrome for Testing 148.0.7778.216's
//! (`getComputedStyle`, headless, one minimal page per case, same markup).
//!
//! Run by: `cargo test -p rustkit-engine --lib --features headless
//! svg_attr_var_tests`.

use super::*;

/// The rules every case shares: the variables sit on an HTML ancestor of
/// the svg, set by a stylesheet rule (github's shape).
const CSS: &str = ".h{--c:rgb(242,245,243);--s:rgb(10,20,30);--g:rgb(0,128,0);--bad:12px;--o:0.5}";

fn page(css: &str, svg: &str) -> String {
    format!(
        "<!DOCTYPE html><style>body{{margin:0}}{CSS}{css}</style>\
         <div class=h><svg id=s width=100 height=100>{svg}</svg></div>"
    )
}

/// The solid fill colours (rgba, alpha x100) and stroke colours each
/// cached svg of `html` paints, in paint order.
fn painted(html: &str) -> (Vec<(u8, u8, u8, u8)>, Vec<(u8, u8, u8)>) {
    let document = Rc::new(Document::parse_html(html).expect("parse"));
    let engine = Engine::new(EngineConfig::default()).expect("engine");
    engine.cache_svg_paint_styles(&document, EngineViewId::new(), Some((800.0, 600.0)));
    engine.lctx.cache_inline_svgs(&document, None);
    let (mut fills, mut strokes) = (Vec::new(), Vec::new());
    for svg in document.get_elements_by_tag_name_shadow_including("svg") {
        let key = Engine::inline_svg_key(&engine.lctx.inline_svg_markup_styled(&svg));
        let svg_cache = engine.lctx.svg_cache.borrow();
        let doc = svg_cache.get(&key).expect("the svg parsed");
        for c in doc.render(0.0, 0.0, 100.0, 100.0) {
            match c {
                rustkit_layout::DisplayCommand::FillRect { color, .. }
                | rustkit_layout::DisplayCommand::FillPolygon { color, .. } => {
                    fills.push((color.r, color.g, color.b, (color.a * 100.0).round() as u8))
                }
                rustkit_layout::DisplayCommand::StrokeRect { color, .. }
                | rustkit_layout::DisplayCommand::StrokePolygon { color, .. } => {
                    strokes.push((color.r, color.g, color.b))
                }
                _ => {}
            }
        }
    }
    fills.dedup();
    strokes.dedup();
    (fills, strokes)
}

/// `getComputedStyle(#p).fill` / `.stroke` after loading `html`.
fn computed(html: &str) -> (String, String) {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        })
        .expect("view");
    engine.load_html(view, html).expect("load_html");
    let read = |engine: &mut Engine, prop: &str| {
        let value = engine
            .execute_script(
                view,
                &format!("String(getComputedStyle(document.getElementById('p')).{prop})"),
            )
            .unwrap();
        value
            .strip_prefix("String(\"")
            .and_then(|v| v.strip_suffix("\")"))
            .unwrap_or(&value)
            .to_string()
    };
    let fill = read(&mut engine, "fill");
    let stroke = read(&mut engine, "stroke");
    (fill, stroke)
}

const RECT: &str = "<rect id=p width=100 height=100";

#[test]
fn fill_var_from_an_ancestor_rule() {
    // Chrome 148: rgb(242, 245, 243) (github's hero).
    let html = page("", &format!("{RECT} fill=\"var(--c)\"/>"));
    assert_eq!(painted(&html).0, vec![(242, 245, 243, 100)]);
    assert_eq!(computed(&html).0, "rgb(242, 245, 243)");
}

#[test]
fn stroke_var_from_an_ancestor_rule() {
    // Chrome 148: rgb(10, 20, 30).
    let html = page("", &format!("{RECT} fill=none stroke=\"var(--s)\"/>"));
    assert_eq!(painted(&html).1, vec![(10, 20, 30)]);
    assert_eq!(computed(&html).1, "rgb(10, 20, 30)");
}

#[test]
fn stop_color_var_paints_the_gradient() {
    // Chrome 148: both stops compute to rgb(0, 128, 0).
    let html = page(
        "",
        &format!(
            "<defs><linearGradient id=gr><stop offset=0 stop-color=\"var(--g)\"/>\
             <stop offset=1 stop-color=\"var(--g)\"/></linearGradient></defs>{RECT} fill=\"url(#gr)\"/>"
        ),
    );
    assert_eq!(painted(&html).0, vec![(0, 128, 0, 100)]);
}

#[test]
fn a_missing_var_takes_its_fallback() {
    // Chrome 148: rgb(255, 0, 0).
    let html = page("", &format!("{RECT} fill=\"var(--missing, red)\"/>"));
    assert_eq!(painted(&html).0, vec![(255, 0, 0, 100)]);
    assert_eq!(computed(&html).0, "rgb(255, 0, 0)");
}

#[test]
fn an_invalid_var_is_unset_initial_without_a_parent_value() {
    // `--bad: 12px` is no paint: invalid at computed-value time. Chrome
    // 148: rgb(0, 0, 0).
    let html = page("", &format!("{RECT} fill=\"var(--bad)\"/>"));
    assert_eq!(painted(&html).0, vec![(0, 0, 0, 100)]);
    assert_eq!(computed(&html).0, "rgb(0, 0, 0)");
}

#[test]
fn an_invalid_var_is_unset_and_fill_inherits() {
    // Chrome 148: rgb(0, 0, 255) for both: `unset` on an inherited
    // property is the parent's value, not the initial black.
    for value in ["var(--bad)", "var(--missing)"] {
        let html = page("", &format!("<g fill=blue>{RECT} fill=\"{value}\"/></g>"));
        assert_eq!(painted(&html).0, vec![(0, 0, 255, 100)], "{value}");
        assert_eq!(computed(&html).0, "rgb(0, 0, 255)", "{value}");
    }
}

#[test]
fn an_invalid_stop_color_var_is_the_initial_black() {
    // Chrome 148: stop-color rgb(0, 0, 0) (not inherited: unset is initial).
    let html = page(
        "",
        &format!(
            "<defs><linearGradient id=gr><stop offset=0 stop-color=\"var(--bad)\"/>\
             <stop offset=1 stop-color=\"var(--bad)\"/></linearGradient></defs>{RECT} fill=\"url(#gr)\"/>"
        ),
    );
    assert_eq!(painted(&html).0, vec![(0, 0, 0, 100)]);
}

#[test]
fn an_author_rule_beats_the_attribute() {
    // Chrome 148: rgb(0, 0, 255).
    let html = page(
        "#p{fill:rgb(0,0,255)}",
        &format!("{RECT} fill=\"var(--c)\"/>"),
    );
    assert_eq!(painted(&html).0, vec![(0, 0, 255, 100)]);
    assert_eq!(computed(&html).0, "rgb(0, 0, 255)");
}

#[test]
fn variables_set_inside_the_svg() {
    // Chrome 148: rgb(1, 2, 3) from a `style` attribute on a `<g>`,
    // rgb(4, 5, 6) from a rule matching a `<g>`.
    let html = page(
        "",
        &format!("<g style=\"--c: rgb(1,2,3)\">{RECT} fill=\"var(--c)\"/></g>"),
    );
    assert_eq!(painted(&html).0, vec![(1, 2, 3, 100)]);
    assert_eq!(computed(&html).0, "rgb(1, 2, 3)");
    let html = page(
        "g.k{--c:rgb(4,5,6)}",
        &format!("<g class=k>{RECT} fill=\"var(--c)\"/></g>"),
    );
    assert_eq!(painted(&html).0, vec![(4, 5, 6, 100)]);
    assert_eq!(computed(&html).0, "rgb(4, 5, 6)");
}

#[test]
fn a_root_variable() {
    // Chrome 148: rgb(7, 8, 9).
    let html = format!(
        "<!DOCTYPE html><style>:root{{--r:rgb(7,8,9)}}</style><svg width=100 height=100>{RECT} fill=\"var(--r)\"/></svg>"
    );
    assert_eq!(painted(&html).0, vec![(7, 8, 9, 100)]);
}

#[test]
fn opacity_var() {
    // Chrome 148: opacity 0.5.
    let html = page(
        "",
        &format!("{RECT} fill=\"rgb(0,0,255)\" opacity=\"var(--o)\"/>"),
    );
    assert_eq!(painted(&html).0, vec![(0, 0, 255, 50)]);
}
