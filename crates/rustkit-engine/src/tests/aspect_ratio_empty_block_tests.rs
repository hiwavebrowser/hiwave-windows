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

#[test]
fn an_empty_block_sized_by_its_aspect_ratio_keeps_its_box() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let d = Document::parse_html(concat!(
        r#"<body style="margin:0"><div id="o" style="width:600px">"#,
        r#"<div id="r" style="aspect-ratio:2/1"></div>"#,
        r#"<div id="n" style="height:5px"></div>"#,
        r#"</div></body>"#,
    ))
    .expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    root.layout(&Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 0.0),
        ..Default::default()
    });
    // Chromium 141: #r 600 x 300, #n below it at y 300, #o 305 tall.
    let r = by_id(&root, "r")
        .expect("#r has a box")
        .dimensions
        .border_box();
    assert_eq!((r.width, r.height), (600.0, 300.0));
    let n = by_id(&root, "n").expect("#n").dimensions.border_box();
    assert_eq!(n.y, 300.0);
    let o = by_id(&root, "o").expect("#o").dimensions.border_box();
    assert_eq!(o.height, 305.0);
}

/// An empty block whose ratio gives it no height is still an empty
/// block: `aspect-ratio: auto` over an earlier ratio, and a degenerate
/// ratio, add no height, and margins collapse through it (R1 on #673;
/// Chromium 141 numbers). It keeps its box since empty element blocks
/// stopped being dropped; what this pins is that it takes no space.
#[test]
fn an_empty_block_without_a_usable_ratio_is_still_dropped() {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let n_y = |html: &str| {
        let d = Document::parse_html(html).expect("parse");
        let mut root = e.build_layout_from_document(&d, &[]);
        root.layout_with_collapse(
            &Dimensions {
                content: Rect::new(0.0, 0.0, 800.0, 0.0),
                ..Default::default()
            },
            &mut rustkit_layout::MarginCollapseContext::new(),
            &mut rustkit_layout::FloatContext::new(),
        );
        by_id(&root, "n").expect("#n").dimensions.border_box().y
    };
    for reset in ["auto", "initial", "unset"] {
        assert_eq!(
            n_y(&format!(
                concat!(
                    r#"<style>.r{{aspect-ratio:4/1}}.r.x{{aspect-ratio:{}}}</style>"#,
                    r#"<body style="margin:0"><div style="width:400px">"#,
                    r#"<div class="r x"></div><div id="n" style="height:5px"></div></div></body>"#,
                ),
                reset
            )),
            0.0,
            "aspect-ratio: {reset} resets an earlier ratio"
        );
    }
    for ratio in ["0", "0/1", "1/0", "-2"] {
        assert_eq!(
            n_y(&format!(
                concat!(
                    r#"<body style="margin:0"><div style="width:400px;border-top:1px solid">"#,
                    r#"<div style="height:10px;margin-bottom:20px"></div>"#,
                    r#"<div style="aspect-ratio:{}"></div>"#,
                    r#"<div id="n" style="height:10px;margin-top:30px"></div></div></body>"#,
                ),
                ratio
            )),
            41.0,
            "aspect-ratio: {ratio}: the margins collapse through the empty block"
        );
    }
}
