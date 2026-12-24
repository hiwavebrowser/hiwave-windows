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

fn height(root: &LayoutBox, id: &str) -> f32 {
    let b = by_id(root, id).unwrap_or_else(|| panic!("no box #{id}"));
    b.dimensions.border_box().height
}

#[test]
fn a_span_flex_item_is_its_line_height_tall_not_the_fonts_content_area() {
    // Athena's repro (#419): as an inline box the span took Arial's
    // content area, 8.9375px at 8px.
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:flex;font:8px/8px Arial">"#,
        r#"<span id="s">x</span></div></body>"#,
    )) {
        assert_eq!(height(&root, "s"), 8.0);
    }
}

#[test]
fn a_span_flex_item_honours_a_small_line_height() {
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:flex;font:8px Arial;line-height:5px">"#,
        r#"<span id="s">x</span></div></body>"#,
    )) {
        assert_eq!(height(&root, "s"), 5.0);
    }
}

#[test]
fn a_span_grid_item_is_blockified() {
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:grid;font:8px/8px Arial">"#,
        r#"<span id="s">x</span></div></body>"#,
    )) {
        let s = by_id(&root, "s").expect("span");
        assert_eq!(s.style.display, rustkit_css::Display::Block);
        assert_eq!(height(&root, "s"), 8.0);
    }
}

#[test]
fn inline_level_items_compute_to_their_block_level_equivalent() {
    for root in laid_out(concat!(
        r#"<body style="margin:0"><div style="display:inline-flex">"#,
        r#"<span id="f" style="display:inline-flex">a</span>"#,
        r#"<span id="g" style="display:inline-grid">b</span>"#,
        r#"<span id="b" style="display:inline-block">c</span>"#,
        r#"</div><span id="out" style="display:inline-block">d</span></body>"#,
    )) {
        let d = |id| by_id(&root, id).expect(id).style.display;
        assert_eq!(d("f"), rustkit_css::Display::Flex);
        assert_eq!(d("g"), rustkit_css::Display::Grid);
        assert_eq!(d("b"), rustkit_css::Display::Block);
        assert_eq!(d("out"), rustkit_css::Display::InlineBlock, "only flex/grid items");
    }
}

#[test]
fn an_absolute_anchor_and_a_float_are_blockified() {
    for root in laid_out(concat!(
        r#"<style>a#a{position:absolute;display:inline;float:left;top:0;left:0}"#,
        r#"span#f{float:left;display:inline}</style>"#,
        r#"<body style="margin:0"><a id="a" href="https://example.com">x</a>"#,
        r#"<span id="f">y</span></body>"#,
    )) {
        let a = by_id(&root, "a").expect("anchor");
        assert_eq!(a.style.display, rustkit_css::Display::Block);
        assert_eq!(a.position, rustkit_layout::Position::Absolute);
        assert_eq!(a.style.float, rustkit_css::Float::None);
        let f = by_id(&root, "f").expect("float");
        assert_eq!(f.style.display, rustkit_css::Display::Block);
        assert_eq!(f.float, rustkit_css::Float::Left);
    }
}

#[test]
fn an_unknown_element_stays_inline_and_known_blocks_stay_blocks() {
    for root in laid_out(concat!(
        r#"<body style="margin:0"><shreddit-post-flair id="f">flair</shreddit-post-flair>"#,
        r#"<div id="d">d</div><hgroup id="hg">h</hgroup><search id="se">s</search>"#,
        r#"<details id="de" open>d</details><summary id="su">u</summary></body>"#,
    )) {
        let flair = by_id(&root, "f").expect("flair");
        assert_eq!(flair.style.display, rustkit_css::Display::Inline);
        assert!(
            flair.dimensions.border_box().width < 400.0,
            "inline flair filled the line: {}",
            flair.dimensions.border_box().width
        );
        assert_eq!(by_id(&root, "d").expect("div").style.display, rustkit_css::Display::Block);
        assert!(by_id(&root, "d").expect("div").dimensions.border_box().width > 700.0);
        for id in ["hg", "se", "de", "su"] {
            assert_eq!(
                by_id(&root, id).unwrap_or_else(|| panic!("no box #{id}")).style.display,
                rustkit_css::Display::Block,
                "#{id}"
            );
        }
    }
}

#[test]
fn display_contents_hoists_its_children_and_keeps_no_box() {
    for root in laid_out(concat!(
        r#"<style>body{margin:0}#host{display:flex;width:400px;height:40px;margin:0}"#,
        r#"#slotted{display:block;width:60px;height:40px;margin:0;padding:0}</style>"#,
        r#"<body><div id="host"><template shadowrootmode="open">"#,
        r#"<style>.contents{display:contents}"#,
        r#"#kid{display:block;width:50px;height:40px;margin:0;padding:0}</style>"#,
        r#"<div id="bar" class="contents"><div id="kid"></div><slot id="slot" name="s"></slot></div>"#,
        r#"</template><span id="slotted" slot="s"></span></div></body>"#,
    )) {
        assert!(by_id(&root, "bar").is_none(), "contents element generated a box");
        assert!(by_id(&root, "slot").is_none(), "slot generated a box");
        // Shadow boxes are not addressed by `#id` in the identity path
        // the light-tree finder uses. The host's flex line is the check:
        // a 50px shadow child and the 60px assigned span, side by side.
        let host = by_id(&root, "host").expect("host");
        let mut sized = Vec::new();
        fn collect(b: &LayoutBox, out: &mut Vec<rustkit_layout::Rect>) {
            let rect = b.dimensions.border_box();
            if rect.width > 1.0 && rect.height > 1.0 {
                out.push(rect);
            }
            for child in &b.children {
                collect(child, out);
            }
        }
        collect(host, &mut sized);
        let kid = sized.iter().find(|r| (r.width - 50.0).abs() < 0.5).expect("50px child");
        let slotted = sized.iter().find(|r| (r.width - 60.0).abs() < 0.5).expect("60px child");
        assert!(
            (slotted.x - (kid.x + 50.0)).abs() < 0.5,
            "slotted child was not a flex item beside the shadow child: {sized:?}"
        );
    }
}
