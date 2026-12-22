use super::*;

fn seam_style(display_inline: bool) -> ComputedStyle {
    let mut s = ComputedStyle::new();
    s.font_family = "system-ui".to_string();
    s.font_size = Length::Px(32.0);
    s.white_space = rustkit_css::WhiteSpace::Nowrap;
    if display_inline {
        s.display = rustkit_css::Display::Inline;
    }
    s
}

fn seam_run_width(text: &str) -> f32 {
    measure_text_with_spacing(
        text,
        "system-ui",
        32.0,
        rustkit_css::FontWeight(400),
        rustkit_css::FontStyle::Normal,
        0.0,
        0.0,
    )
    .width
}

/// WPT break-boundary-2-chars-002: `abc<span>xyz</span>def` lays out
/// exactly as the one run `abcxyzdef` — Blink shapes across same-font
/// inline seams, so SF's `c|x` and `z|d` pairs kern.
fn seam_parent(span_padding: f32) -> LayoutBox {
    let mut parent = LayoutBox::new(BoxType::Block, seam_style(false));
    parent.dimensions.content = Rect::new(0.0, 0.0, 600.0, 0.0);
    parent.children.push(LayoutBox::new(BoxType::Text("abc".into()), seam_style(false)));
    let mut span_style = seam_style(true);
    span_style.padding_left = Length::Px(span_padding);
    let mut span = LayoutBox::new(BoxType::Inline, span_style);
    span.children.push(LayoutBox::new(BoxType::Text("xyz".into()), seam_style(false)));
    parent.children.push(span);
    parent.children.push(LayoutBox::new(BoxType::Text("def".into()), seam_style(false)));
    parent.layout_block_children(None);
    parent
}

#[test]
fn text_kerns_across_an_inline_seam_like_one_run() {
    let parent = seam_parent(0.0);
    let xyz = &parent.children[1].children[0];
    let def = &parent.children[2];
    let one_run_abc = seam_run_width("abcx") - seam_run_width("x");
    let one_run_abcxyz = seam_run_width("abcxyzd") - seam_run_width("d");
    assert!(
        (xyz.dimensions.content.x - one_run_abc).abs() < 0.02,
        "xyz at {} for one-run {}",
        xyz.dimensions.content.x,
        one_run_abc
    );
    assert!(
        (def.dimensions.content.x - one_run_abcxyz).abs() < 0.02,
        "def at {} for one-run {}",
        def.dimensions.content.x,
        one_run_abcxyz
    );
    // Non-vacuity: the seams really do kern in SF (probe: 142.19 vs 142.81
    // at 32px), so on macOS the asserts above are not trivially true. That
    // is a fact about the font, not the engine: Windows' system-ui (Segoe
    // UI) has no kerning for these pairs, per-node == one-run exactly
    // (94.515625 at 32px), and the asserts above are then vacuous but
    // still correct. Check the premise before relying on it.
    let per_node = seam_run_width("abc") + seam_run_width("xyz");
    if per_node - one_run_abcxyz > 0.1 {
        assert!(per_node - def.dimensions.content.x > 0.1);
    } else {
        eprintln!(
            "system-ui does not kern c|x or z|d here ({per_node} per node vs \
             {one_run_abcxyz} one run); the seam assertions above hold but are \
             vacuous on this font"
        );
    }
}

#[test]
fn a_padded_inline_edge_breaks_the_seam() {
    let parent = seam_parent(4.0);
    let span = &parent.children[1];
    let abc_w = seam_run_width("abc");
    // The span's margin box starts right after the unkerned run.
    assert!(
        (span.dimensions.margin_box().x - abc_w).abs() < 0.02,
        "span margin box at {} for {}",
        span.dimensions.margin_box().x,
        abc_w
    );
}
