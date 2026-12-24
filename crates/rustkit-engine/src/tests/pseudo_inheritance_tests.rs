use super::*;
use rustkit_layout::{Dimensions, Rect};

/// Laid out through both entry points: `layout()` and
/// `layout_with_collapse` (what `relayout` runs for the page).
fn laid_out(html: &str) -> Vec<LayoutBox> {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let d = Document::parse_html(html).expect("parse");
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 0.0),
        ..Default::default()
    };
    let mut plain = e.build_layout_from_document(&d, &[]);
    plain.layout(&cb);
    let mut engine_path = e.build_layout_from_document(&d, &[]);
    engine_path.layout_with_collapse(
        &cb,
        &mut rustkit_layout::MarginCollapseContext::new(),
        &mut rustkit_layout::FloatContext::new(),
    );
    vec![plain, engine_path]
}

fn by_id<'a>(b: &'a LayoutBox, id: &str) -> Option<&'a LayoutBox> {
    if b.identity.as_ref().is_some_and(|i| i.selector == format!("#{id}")) {
        return Some(b);
    }
    b.children.iter().find_map(|c| by_id(c, id))
}

fn a(root: &LayoutBox) -> &LayoutBox {
    by_id(root, "a").expect("no box #a")
}

const STYLE: &str =
    "#a{font-size:17px;line-height:22px;color:rgb(10,20,30);font-family:Arial}";

#[test]
fn an_inline_pseudo_shares_the_line_with_its_elements_text() {
    // Chrome 148: one 22px line. The pseudo inherited no line-height or
    // font, so it sat on a line of its own and the block was 40.8.
    for pseudo in [r#"#a:before{content:"> "}"#, r#"#a:after{content:" <"}"#] {
        for (path, root) in laid_out(&format!(
            r#"<!doctype html><style>{STYLE}{pseudo}</style><body style="margin:0"><div id="a">text</div></body>"#
        ))
        .into_iter()
        .enumerate()
        {
            assert_eq!(a(&root).dimensions.border_box().height, 22.0, "{pseudo} path {path}");
        }
    }
}

#[test]
fn a_pseudo_inherits_its_elements_text_style() {
    let root = laid_out(&format!(
        r#"<!doctype html><style>{STYLE}#a:before{{content:"x";font-size:2em}}#a:after{{content:"y"}}</style><body><div id="a">t</div></body>"#
    ))
    .pop()
    .expect("root");
    let a = a(&root);
    let before = &a.children[0].style;
    let after = &a.children.last().expect("after").style;
    assert_eq!(after.color, rustkit_css::Color::new(10, 20, 30, 1.0));
    assert_eq!(after.font_size, rustkit_css::Length::Px(17.0));
    assert_eq!(after.line_height, rustkit_css::LineHeight::Px(22.0));
    assert_eq!(after.font_family, a.style.font_family);
    // em resolves against the element (the pseudo's parent).
    assert_eq!(before.font_size, rustkit_css::Length::Px(34.0));
}

#[test]
fn a_pseudos_own_declarations_still_win() {
    let root = laid_out(&format!(
        r#"<!doctype html><style>{STYLE}#a:before{{content:"x";color:red;line-height:normal}}</style><body><div id="a">t</div></body>"#
    ))
    .pop()
    .expect("root");
    let before = &a(&root).children[0].style;
    assert_eq!(before.color, rustkit_css::Color::new(255, 0, 0, 1.0));
    assert_eq!(before.line_height, rustkit_css::LineHeight::Normal);
}

#[test]
fn a_pseudo_is_inline_by_default_and_blockified_in_a_flex_container() {
    let root = laid_out(&format!(
        r#"<!doctype html><style>{STYLE}#a:before{{content:"x"}}#f{{display:flex}}#f:before{{content:"y"}}</style><body><div id="a">t</div><div id="f">u</div></body>"#
    ))
    .pop()
    .expect("root");
    assert_eq!(a(&root).children[0].style.display, rustkit_css::Display::Inline);
    let f = by_id(&root, "f").expect("no box #f");
    assert_eq!(f.children[0].style.display, rustkit_css::Display::Block);
}
