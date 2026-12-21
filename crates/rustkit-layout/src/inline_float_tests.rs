use super::*;

pub(super) fn containing_1000() -> Dimensions {
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 1000.0, 600.0);
    cb
}

#[test]
fn test_auto_margins_center_fixed_width() {
    // width: 600px; margin: 0 auto → 200px each side (CSS 2.1 §10.3.3)
    let mut style = ComputedStyle::new();
    style.width = Length::Px(600.0);
    style.margin_left = Length::Auto;
    style.margin_right = Length::Auto;
    let mut layout_box = LayoutBox::new(BoxType::Block, style);
    layout_box.calculate_block_width(&containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 600.0);
    assert_eq!(layout_box.dimensions.margin.left, 200.0);
    assert_eq!(layout_box.dimensions.margin.right, 200.0);
}

fn containing_200() -> Dimensions {
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 200.0, 600.0);
    cb
}

const LONG_TEXT: &str = "The quick brown fox jumps over the lazy dog again \
                         and again until the line has no choice but to wrap";

#[test]
fn test_text_wraps_into_line_boxes() {
    // Overflowing text in a 200px block wraps: multiple lines, each within
    // the container, box height = line_count * line-height (CSS2 §9.4.2).
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::new(BoxType::Text(LONG_TEXT.to_string()), style);
    layout_box.layout_text(LONG_TEXT.to_string(), &containing_200());

    let lines = layout_box.text_lines.as_ref().expect("text should wrap");
    assert!(
        lines.len() > 1,
        "expected multiple lines, got {}",
        lines.len()
    );
    for line in lines {
        assert!(
            line.width <= 200.0 + 0.5,
            "line '{}' overflows container: {}px",
            line.text,
            line.width
        );
    }
    let line_height = layout_box.get_line_height();
    assert_eq!(
        layout_box.dimensions.content.height,
        lines.len() as f32 * line_height
    );
    // Wrapped fragment spans from the container origin (per-line offsets
    // handle text-align), never a single shifted run.
    assert_eq!(layout_box.dimensions.content.x, 0.0);
}

/// css-text-3 §7.3 receipt for a justified line: its natural width plus
/// the distributed slack reaches the container edge.
fn justified_width(line: &TextLine) -> f32 {
    let natural = TextLine::natural_ink_width(&line.text, &ComputedStyle::new(), 16.0)
        .expect("the test text shapes one glyph per char");
    assert!(
        natural <= line.width,
        "the ink width never exceeds the wrap width (which keeps the break-point space): {natural} vs {}",
        line.width
    );
    line.x_offset
        + natural
        + line.justify_space
            * TextLine::justification_opportunities(line.text.trim_end()) as f32
}

#[test]
fn justified_wrapped_lines_fill_the_container_except_the_last() {
    // text-align: justify (css-text-3 §7.3): every soft-wrapped line
    // spreads its slack over its word separators and ends at the
    // container edge; the block's last line keeps natural spacing.
    // Before n49 the Justify arm was `0.0 // (complex)` and every
    // justified paragraph on every page painted start-aligned.
    let mut style = ComputedStyle::new();
    style.text_align = TextAlign::Justify;
    let mut layout_box = LayoutBox::new(BoxType::Text(LONG_TEXT.to_string()), style);
    layout_box.layout_text(LONG_TEXT.to_string(), &containing_200());
    let n = layout_box.text_lines.as_ref().expect("text should wrap").len();
    assert!(n >= 3, "need at least three lines, got {n}");

    let mut children = vec![layout_box];
    LayoutBox::apply_text_align_offset(&mut children, 200.0, 200.0, TextAlign::Justify);
    let lines = children[0].text_lines.as_ref().unwrap();
    for (k, line) in lines.iter().enumerate().take(n - 1) {
        assert_eq!(line.x_offset, 0.0, "justify never shifts a line (line {k})");
        let gaps = TextLine::justification_opportunities(line.text.trim_end());
        assert!(gaps > 0, "line {k} '{}' has no word separator", line.text);
        assert!(
            line.justify_space > 0.0,
            "line {k} '{}' must be justified, justify_space = {}",
            line.text,
            line.justify_space
        );
        assert!(
            (justified_width(line) - 200.0).abs() < 0.01,
            "line {k} '{}' must end at the container edge: {}",
            line.text,
            justified_width(line)
        );
    }
    let last = &lines[n - 1];
    assert_eq!(last.justify_space, 0.0, "the block's last line is never justified");
}

#[test]
fn justify_leaves_left_lines_and_preserved_newlines_alone() {
    // Left: no expansion. pre-wrap: a wrapped line may end in a forced
    // break, which justification must not stretch (css-text-3 §7.3).
    for (align, ws) in [
        (TextAlign::Left, rustkit_css::WhiteSpace::Normal),
        (TextAlign::Justify, rustkit_css::WhiteSpace::PreWrap),
    ] {
        let mut style = ComputedStyle::new();
        style.text_align = align;
        style.white_space = ws;
        let mut layout_box = LayoutBox::new(BoxType::Text(LONG_TEXT.to_string()), style);
        layout_box.layout_text(LONG_TEXT.to_string(), &containing_200());
        assert!(layout_box.text_lines.as_ref().map_or(0, |l| l.len()) > 1);
        let mut children = vec![layout_box];
        LayoutBox::apply_text_align_offset(&mut children, 200.0, 200.0, align);
        for line in children[0].text_lines.as_ref().unwrap() {
            assert_eq!(
                line.justify_space, 0.0,
                "{align:?}/{ws:?}: line '{}' must not be justified",
                line.text
            );
        }
    }
}

#[test]
fn justify_midline_split_skips_line_zero_and_the_open_last_line() {
    // A run that starts after a sibling: line 0 is a mixed line (its
    // slack belongs to the sibling's spaces too — not distributed, it
    // stays start-aligned, ledgered), middle lines fill the container,
    // the open last line is left natural.
    let parent = midline_split_parent(TextAlign::Justify);
    assert_eq!(parent.children[0].dimensions.content.x, 0.0, "the prior sibling never moves");
    let t = &parent.children[1];
    let flow0 = t.text_flow_first_offset.unwrap();
    let tls = t.text_lines.as_ref().unwrap();
    let n = tls.len();
    assert!(n >= 3, "need line0 + middle + last, got {n}");
    assert!((tls[0].x_offset - flow0).abs() < 0.01, "line 0 keeps its FLOW offset");
    assert_eq!(tls[0].justify_space, 0.0, "line 0 of a split is a mixed line: not justified");
    for (k, tl) in tls.iter().enumerate().take(n - 1).skip(1) {
        assert_eq!(tl.x_offset, 0.0, "middle line {k} sits at the origin");
        assert!(
            (justified_width(tl) - 200.0).abs() < 0.01,
            "middle line {k} '{}' must end at the container edge: {}",
            tl.text,
            justified_width(tl)
        );
    }
    assert_eq!(tls[n - 1].justify_space, 0.0, "the open last line is never justified");
}

#[test]
fn test_text_nowrap_stays_single_line() {
    let mut style = ComputedStyle::new();
    style.white_space = rustkit_css::WhiteSpace::Nowrap;
    let mut layout_box = LayoutBox::new(BoxType::Text(LONG_TEXT.to_string()), style);
    layout_box.layout_text(LONG_TEXT.to_string(), &containing_200());

    assert!(layout_box.text_lines.is_none(), "nowrap must not wrap");
    assert_eq!(
        layout_box.dimensions.content.height,
        layout_box.get_line_height()
    );
}

#[test]
fn test_short_text_does_not_wrap() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::new(BoxType::Text("short".to_string()), style);
    layout_box.layout_text("short".to_string(), &containing_200());

    assert!(layout_box.text_lines.is_none());
    assert_eq!(
        layout_box.dimensions.content.height,
        layout_box.get_line_height()
    );
}

#[test]
fn test_wrapped_lines_center_align() {
    // IFC Slice A contract: layout_text NEVER self-aligns (x_offset
    // stays 0); the parent's apply_text_align_offset is the sole owner
    // and sets each visual line's offset against the container.
    let mut style = ComputedStyle::new();
    style.text_align = TextAlign::Center;
    let mut layout_box = LayoutBox::new(BoxType::Text(LONG_TEXT.to_string()), style);
    layout_box.layout_text(LONG_TEXT.to_string(), &containing_200());

    for line in layout_box.text_lines.as_ref().expect("text should wrap") {
        assert_eq!(
            line.x_offset, 0.0,
            "leaf must not self-align (line '{}')",
            line.text
        );
    }

    let mut children = vec![layout_box];
    LayoutBox::apply_text_align_offset(&mut children, 200.0, 200.0, TextAlign::Center);
    for line in children[0].text_lines.as_ref().unwrap() {
        let expected = ((200.0 - line.width) / 2.0).max(0.0);
        assert!(
            (line.x_offset - expected).abs() < 0.01,
            "line '{}': x_offset {} != centered {}",
            line.text,
            line.x_offset,
            expected
        );
    }
}

#[test]
fn test_lone_text_centers_via_parent_line_record() {
    // A block with ONE text child and text-align:center — the leaf takes
    // the block path (inline gate needs cursor_x > 0), so centering must
    // arrive via the parent's single-item line record. This is the h1
    // headline case on every gradient page.
    let mut parent_style = ComputedStyle::new();
    parent_style.text_align = TextAlign::Center;
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);
    parent.dimensions.content = Rect::new(0.0, 0.0, 700.0, 0.0);

    let mut text_style = ComputedStyle::new();
    text_style.text_align = TextAlign::Center; // inherited, but leaf must ignore it
    text_style.font_size = Length::Px(32.0);
    parent.children.push(LayoutBox::new(
        BoxType::Text("Hello".to_string()),
        text_style,
    ));

    parent.layout_block_children(None);

    let t = &parent.children[0];
    let w = t.dimensions.content.width;
    let expected = (700.0 - w) / 2.0;
    assert!(
        (t.dimensions.content.x - expected).abs() < 1.0,
        "lone centered text should sit at ({expected}), got {} (w={w})",
        t.dimensions.content.x
    );
}

#[test]
fn test_inline_line_shifts_as_unit() {
    // [Inline(bold), Text(" world")] under center: the recorded line
    // shifts as ONE unit — relative spacing preserved, and the inline
    // box's inner text moves WITH the box (subtree shift; the old
    // box-only shift left descendants behind once leaves stopped
    // self-aligning).
    let mut parent_style = ComputedStyle::new();
    parent_style.text_align = TextAlign::Center;
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);
    parent.dimensions.content = Rect::new(0.0, 0.0, 600.0, 0.0);

    let mut b_style = ComputedStyle::new();
    b_style.display = rustkit_css::Display::Inline;
    b_style.font_weight = rustkit_css::FontWeight(700);
    let mut b = LayoutBox::new(BoxType::Inline, b_style);
    b.children.push(LayoutBox::new(
        BoxType::Text("bold".to_string()),
        ComputedStyle::new(),
    ));
    parent.children.push(b);
    parent.children.push(LayoutBox::new(
        BoxType::Text(" world".to_string()),
        ComputedStyle::new(),
    ));

    parent.layout_block_children(None);

    let b = &parent.children[0];
    let t = &parent.children[1];
    let line_w = b.dimensions.margin_box().width + t.dimensions.content.width;
    let expected_start = (600.0 - line_w) / 2.0;
    assert!(
        (b.dimensions.content.x - expected_start).abs() < 1.5,
        "line should start near {expected_start}, got {}",
        b.dimensions.content.x
    );
    // Inner text of the inline box moved with it (subtree shift).
    let inner = &b.children[0];
    assert!(
        (inner.dimensions.content.x - b.dimensions.content.x).abs() < 0.5,
        "inline box inner text must move with the box: box.x={} inner.x={}",
        b.dimensions.content.x,
        inner.dimensions.content.x
    );
    // And the following text sits right after the inline box.
    assert!(
        t.dimensions.content.x > b.dimensions.content.x,
        "second run must stay to the right of the first"
    );
}

/// IFC Slice B2 test rig: `[Text("Hi"), Text(LONG)]` in a 200px block.
/// "Hi" joins the line at cursor 0; the long run does not fit the
/// remainder and takes the phase-5 mid-line split.
fn midline_split_parent(text_align: TextAlign) -> LayoutBox {
    let mut parent_style = ComputedStyle::new();
    parent_style.text_align = text_align;
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);
    parent.dimensions.content = Rect::new(0.0, 0.0, 200.0, 0.0);
    parent.children.push(LayoutBox::new(
        BoxType::Text("Hi".to_string()),
        ComputedStyle::new(),
    ));
    parent.children.push(LayoutBox::new(
        BoxType::Text(LONG_TEXT.to_string()),
        ComputedStyle::new(),
    ));
    parent.layout_block_children(None);
    parent
}

#[test]
fn a_long_first_run_keeps_its_last_line_open_for_the_next_sibling() {
    // CSS2 §9.4.2: inline content after a wrapped run continues on the
    // run's LAST line box. Before n49 a run at cursor 0 took the block
    // path, which closed all its lines, so the sibling started a new
    // line under it ("one span wraps to a different line" on
    // article-typography: `…used as an` / `<span>ornamental…`).
    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    parent.dimensions.content = Rect::new(0.0, 0.0, 200.0, 0.0);
    parent.children.push(LayoutBox::new(
        BoxType::Text(LONG_TEXT.to_string()),
        ComputedStyle::new(),
    ));
    parent.children.push(LayoutBox::new(
        BoxType::Text("Hi".to_string()),
        ComputedStyle::new(),
    ));
    parent.layout_block_children(None);

    let run = &parent.children[0];
    let tls = run.text_lines.as_ref().expect("the long run wraps");
    let n = tls.len();
    assert!(n >= 2);
    assert_eq!(
        run.text_flow_first_offset,
        Some(0.0),
        "a run at the line start is a flow split with FLOW offset 0"
    );
    assert_eq!(tls[0].x_offset, 0.0);
    let lh = run.get_line_height();
    let last_top = run.dimensions.content.y + (n as f32 - 1.0) * lh;
    let last_w = tls[n - 1].width;
    let hi = &parent.children[1];
    assert!(
        (hi.dimensions.content.y - last_top).abs() < 0.01,
        "the sibling must sit on the run's last line (top {last_top}), got y={}",
        hi.dimensions.content.y
    );
    assert!(
        (hi.dimensions.content.x - last_w).abs() < 0.01,
        "the sibling must continue after the last line's ink ({last_w}), got x={}",
        hi.dimensions.content.x
    );
    assert!(
        (parent.dimensions.content.height - n as f32 * lh).abs() < 0.01,
        "the block is exactly n line boxes tall, got {}",
        parent.dimensions.content.height
    );
}

#[test]
fn center_midline_split_line0_uses_flow_plus_align() {
    // Line 0 = "Hi" + the run's first visual line, centered as ONE
    // unit: the prior sibling shifts by O₀ and the first fragment gets
    // FLOW ⊕ ALIGN — never pure-centered as if it owned the line.
    let parent = midline_split_parent(TextAlign::Center);
    let hi_w = parent.children[0].dimensions.content.width;
    let t = &parent.children[1];
    let flow0 = t
        .text_flow_first_offset
        .expect("long run must be laid out mid-line (phase-5 split)");
    assert!(
        (flow0 - hi_w).abs() < 0.5,
        "FLOW offset must be the cursor at entry"
    );
    let tls = t
        .text_lines
        .as_ref()
        .expect("split run must have visual lines");
    assert!(
        tls.len() >= 2,
        "run must span multiple lines, got {}",
        tls.len()
    );
    let line0_w = flow0 + tls[0].width;
    let o0 = ((200.0 - line0_w) / 2.0).max(0.0);
    assert!(
        o0 > 1.0,
        "fixture must leave real centering slack (o0={o0})"
    );
    assert!(
        (parent.children[0].dimensions.content.x - o0).abs() < 0.5,
        "prior sibling must shift by O0={o0}, got x={}",
        parent.children[0].dimensions.content.x
    );
    assert!(
        (tls[0].x_offset - (flow0 + o0)).abs() < 0.5,
        "line-0 fragment must be FLOW+ALIGN ({}), got {}",
        flow0 + o0,
        tls[0].x_offset
    );
}

#[test]
fn center_midline_split_does_not_stomp_earlier_text_lines() {
    // The close of the OPEN last line must touch only the last visual
    // line; line 0 keeps FLOW⊕ALIGN and middles keep pure per-line
    // centering.
    let parent = midline_split_parent(TextAlign::Center);
    let t = &parent.children[1];
    let flow0 = t.text_flow_first_offset.unwrap();
    let tls = t.text_lines.as_ref().unwrap();
    let n = tls.len();
    assert!(n >= 3, "need line0 + middle + last, got {n}");
    let o0 = ((200.0 - (flow0 + tls[0].width)) / 2.0).max(0.0);
    assert!(
        (tls[0].x_offset - (flow0 + o0)).abs() < 0.5,
        "line 0 stomped: expected {}, got {}",
        flow0 + o0,
        tls[0].x_offset
    );
    for (k, tl) in tls.iter().enumerate().take(n - 1).skip(1) {
        let pure = ((200.0 - tl.width) / 2.0).max(0.0);
        assert!(
            (tl.x_offset - pure).abs() < 0.5,
            "middle line {k} must center independently: expected {pure}, got {}",
            tl.x_offset
        );
    }
    let pure_last = ((200.0 - tls[n - 1].width) / 2.0).max(0.0);
    assert!(
        (tls[n - 1].x_offset - pure_last).abs() < 0.5,
        "last line (no followers) must center on its own width: expected {pure_last}, got {}",
        tls[n - 1].x_offset
    );
}

#[test]
fn left_midline_split_offsets_unchanged() {
    // Phase-5 regression guard: under Left the FLOW offsets are final —
    // line 0 starts at the cursor, every other line at the origin, and
    // the prior sibling never moves.
    let parent = midline_split_parent(TextAlign::Left);
    assert_eq!(parent.children[0].dimensions.content.x, 0.0);
    let t = &parent.children[1];
    let flow0 = t.text_flow_first_offset.unwrap();
    let tls = t.text_lines.as_ref().unwrap();
    assert!(tls.len() >= 2);
    assert!(
        (tls[0].x_offset - flow0).abs() < 0.01,
        "line 0 must keep its FLOW offset {flow0}, got {}",
        tls[0].x_offset
    );
    for (k, tl) in tls.iter().enumerate().skip(1) {
        assert_eq!(tl.x_offset, 0.0, "line {k} must sit at the flow origin");
    }
}

#[test]
fn right_midline_split_line_ends_at_container() {
    // Every closed visual line's ink must end at the container's right
    // edge; the open last line right-aligns on its own width.
    let parent = midline_split_parent(TextAlign::Right);
    let t = &parent.children[1];
    let tls = t.text_lines.as_ref().unwrap();
    let n = tls.len();
    assert!(n >= 2);
    // Line 0 ends at the container edge (prior sibling + fragment
    // shifted together, so the fragment's own right edge is the line's).
    assert!(
        (tls[0].x_offset + tls[0].width - 200.0).abs() < 0.5,
        "line 0 must end at 200, ends at {}",
        tls[0].x_offset + tls[0].width
    );
    for (k, tl) in tls.iter().enumerate().skip(1) {
        assert!(
            (tl.x_offset + tl.width - 200.0).abs() < 0.5,
            "line {k} must end at 200, ends at {}",
            tl.x_offset + tl.width
        );
    }
    // The prior sibling sits immediately left of line-0's fragment.
    let hi = &parent.children[0];
    assert!(
        (hi.dimensions.content.x + hi.dimensions.content.width - tls[0].x_offset).abs() < 1.0,
        "prior sibling must abut the first fragment"
    );
}

#[test]
fn test_image_max_width_preserves_aspect() {
    // 100x100 natural; max-width: 80px → 80x80 (CSS 2.1 §10.4)
    let mut style = ComputedStyle::new();
    style.max_width = Length::Px(80.0);
    let mut layout_box = LayoutBox::new(
        BoxType::Image {
            url: String::new(),
            natural_width: 100.0,
            natural_height: 100.0,
        },
        style,
    );
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 80.0);
    assert_eq!(layout_box.dimensions.content.height, 80.0);
}

#[test]
fn test_image_max_height_preserves_aspect() {
    // 200x100 natural; max-height: 60px → 120x60
    let mut style = ComputedStyle::new();
    style.max_height = Length::Px(60.0);
    let mut layout_box = LayoutBox::new(
        BoxType::Image {
            url: String::new(),
            natural_width: 200.0,
            natural_height: 100.0,
        },
        style,
    );
    layout_box.layout_image(200.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 120.0);
    assert_eq!(layout_box.dimensions.content.height, 60.0);
}

#[test]
fn test_image_max_constraints_ignore_unconstrained() {
    // Natural size within both maxima → untouched
    let mut style = ComputedStyle::new();
    style.max_width = Length::Px(500.0);
    style.max_height = Length::Px(500.0);
    let mut layout_box = LayoutBox::new(
        BoxType::Image {
            url: String::new(),
            natural_width: 100.0,
            natural_height: 100.0,
        },
        style,
    );
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 100.0);
    assert_eq!(layout_box.dimensions.content.height, 100.0);
}

/// A `.test-img` from `websuite/micro/images-intrinsic`: 1px border, and
/// the page's `* { box-sizing: border-box }`.
fn bordered_image_style(box_sizing: BoxSizing) -> ComputedStyle {
    let mut style = ComputedStyle::new();
    style.box_sizing = box_sizing;
    style.border_top_width = Length::Px(1.0);
    style.border_right_width = Length::Px(1.0);
    style.border_bottom_width = Length::Px(1.0);
    style.border_left_width = Length::Px(1.0);
    style
}

fn image_box(style: ComputedStyle) -> LayoutBox {
    LayoutBox::new(
        BoxType::Image {
            url: String::new(),
            natural_width: 100.0,
            natural_height: 100.0,
        },
        style,
    )
}

#[test]
fn an_image_at_its_natural_size_gains_its_border() {
    // images-intrinsic test1: 100x100 natural, `border: 1px solid red`,
    // no specified size. Chrome's border box is 102x102 — an `auto` size
    // is the intrinsic CONTENT size and the border adds outside it, in
    // border-box mode too.
    let mut layout_box = image_box(bordered_image_style(BoxSizing::BorderBox));
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 100.0);
    assert_eq!(layout_box.dimensions.content.height, 100.0);
    assert_eq!(layout_box.dimensions.border_box().width, 102.0);
    assert_eq!(layout_box.dimensions.border_box().height, 102.0);
}

#[test]
fn a_border_box_image_takes_its_border_out_of_a_specified_size() {
    // images-intrinsic test4: `width: 150px; height: 75px` under
    // border-box. Chrome's border box is 150x75, content 148x73.
    let mut style = bordered_image_style(BoxSizing::BorderBox);
    style.width = Length::Px(150.0);
    style.height = Length::Px(75.0);
    let mut layout_box = image_box(style);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 148.0);
    assert_eq!(layout_box.dimensions.content.height, 73.0);
    assert_eq!(layout_box.dimensions.border_box().width, 150.0);
    assert_eq!(layout_box.dimensions.border_box().height, 75.0);
}

#[test]
fn the_horizontal_and_vertical_decorations_are_not_interchangeable() {
    // Every other fixture here is symmetric, so a version of this code
    // that took the border out of the wrong axis would pass all of them.
    // 4px of horizontal border, 6px of vertical: `width: 150px` leaves a
    // 146px content box and `height: 75px` a 69px one.
    let mut style = ComputedStyle::new();
    style.box_sizing = BoxSizing::BorderBox;
    style.border_left_width = Length::Px(1.0);
    style.border_right_width = Length::Px(3.0);
    style.border_top_width = Length::Px(2.0);
    style.border_bottom_width = Length::Px(4.0);
    style.width = Length::Px(150.0);
    style.height = Length::Px(75.0);
    let mut layout_box = image_box(style);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 146.0);
    assert_eq!(layout_box.dimensions.content.height, 69.0);
    assert_eq!(layout_box.dimensions.border_box().width, 150.0);
    assert_eq!(layout_box.dimensions.border_box().height, 75.0);
    // …and the content box sits inside the LEFT/TOP border, not the mean.
    // `containing_1000()` carries a 600px flow cursor, so y is 600 + 2.
    assert_eq!(layout_box.dimensions.content.x, 1.0);
    assert_eq!(layout_box.dimensions.content.y, 602.0);
}

#[test]
fn a_content_box_image_keeps_its_border_outside_a_specified_size() {
    // The other half of the same rule: under the initial `content-box`,
    // `width: 150px` IS the content box and the border box is 152.
    let mut style = bordered_image_style(BoxSizing::ContentBox);
    style.width = Length::Px(150.0);
    style.height = Length::Px(75.0);
    let mut layout_box = image_box(style);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 150.0);
    assert_eq!(layout_box.dimensions.content.height, 75.0);
    assert_eq!(layout_box.dimensions.border_box().width, 152.0);
    assert_eq!(layout_box.dimensions.border_box().height, 77.0);
}

#[test]
fn a_border_box_image_max_width_names_the_border_box() {
    // images-intrinsic test5: `max-width: 80px` on a 100x100 natural
    // image under border-box. Chrome clamps the BORDER box to 80, so the
    // content box is 78 and the aspect ratio holds on 78, not 80.
    let mut style = bordered_image_style(BoxSizing::BorderBox);
    style.max_width = Length::Px(80.0);
    let mut layout_box = image_box(style);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 78.0);
    assert_eq!(layout_box.dimensions.content.height, 78.0);
    assert_eq!(layout_box.dimensions.border_box().width, 80.0);
    assert_eq!(layout_box.dimensions.border_box().height, 80.0);
}

#[test]
fn an_images_border_box_starts_at_the_containing_blocks_content_edge() {
    // The border box is what Chrome's rects are keyed on, so the offsets
    // matter as much as the sizes: with 1px border and 4px padding the
    // content box sits 5px in, and the BORDER box still starts where the
    // containing block's content does.
    let mut style = bordered_image_style(BoxSizing::BorderBox);
    style.padding_left = Length::Px(4.0);
    style.padding_top = Length::Px(4.0);
    style.padding_right = Length::Px(4.0);
    style.padding_bottom = Length::Px(4.0);
    let mut cb = Dimensions::default();
    cb.content = Rect::new(32.0, 40.0, 1000.0, 0.0);
    let mut layout_box = image_box(style);
    layout_box.layout_image(100.0, 100.0, &cb);
    assert_eq!(layout_box.dimensions.content.x, 37.0);
    assert_eq!(layout_box.dimensions.content.y, 45.0);
    assert_eq!(layout_box.dimensions.border_box().x, 32.0);
    assert_eq!(layout_box.dimensions.border_box().y, 40.0);
    assert_eq!(layout_box.dimensions.border_box().width, 110.0);
}

#[test]
fn an_undecorated_image_is_unchanged_by_the_border_box_rule() {
    // The overwhelming majority of images in the corpus carry no border
    // or padding at all; for them content box and border box coincide and
    // nothing about this path may move.
    let mut style = ComputedStyle::new();
    style.box_sizing = BoxSizing::BorderBox;
    style.width = Length::Px(200.0);
    let mut layout_box = image_box(style);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 200.0);
    assert_eq!(layout_box.dimensions.border_box().width, 200.0);
    assert_eq!(layout_box.dimensions.border_box().height, 200.0);
}

/// Every expected number in the `aspect_ratio` tests below was MEASURED
/// against Chrome 148 on this seat (bundled chromium-1194), not derived:
/// a 100x100 natural image with `border: 1px solid red` unless the test
/// says otherwise. Chrome's rows are quoted in each test.
fn ratio_image_box(box_sizing: BoxSizing, ratio: f32) -> LayoutBox {
    let mut style = bordered_image_style(box_sizing);
    style.aspect_ratio = Some(ratio);
    image_box(style)
}

/// 3px left/right and 5px top/bottom borders. Night 19's M5 survived every
/// symmetric fixture in this file, so at least one aspect-ratio fixture
/// has to be able to tell the two axes' decoration apart.
fn asymmetric_ratio_style(box_sizing: BoxSizing, ratio: f32) -> ComputedStyle {
    let mut style = ComputedStyle::new();
    style.box_sizing = box_sizing;
    style.aspect_ratio = Some(ratio);
    style.border_left_width = Length::Px(3.0);
    style.border_right_width = Length::Px(3.0);
    style.border_top_width = Length::Px(5.0);
    style.border_bottom_width = Length::Px(5.0);
    style
}

#[test]
fn a_specified_aspect_ratio_replaces_the_natural_one() {
    // images-intrinsic test11: `width: 160px; aspect-ratio: 16/9` on a
    // square image. Chrome: border box 160.0000 x 90.0000.
    // Before 2026-08-23 this built 160x160 — `style.aspect_ratio` was
    // parsed and never reached a replaced element.
    let mut layout_box = ratio_image_box(BoxSizing::BorderBox, 16.0 / 9.0);
    layout_box.style.width = Length::Px(160.0);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.border_box().width, 160.0);
    assert_eq!(layout_box.dimensions.border_box().height, 90.0);
    assert_eq!(layout_box.dimensions.content.width, 158.0);
    assert_eq!(layout_box.dimensions.content.height, 88.0);
}

#[test]
fn the_ratio_spans_the_box_named_by_box_sizing() {
    // Same declaration under `content-box`. Chrome: border box
    // 162.0000 x 92.0000 — the ratio spans the CONTENT box here, so the
    // border adds outside it. A ratio that always spanned the content box
    // would build the border-box case above 90.875 tall instead of 90.
    let mut layout_box = ratio_image_box(BoxSizing::ContentBox, 16.0 / 9.0);
    layout_box.style.width = Length::Px(160.0);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 160.0);
    assert_eq!(layout_box.dimensions.content.height, 90.0);
    assert_eq!(layout_box.dimensions.border_box().width, 162.0);
    assert_eq!(layout_box.dimensions.border_box().height, 92.0);
}

#[test]
fn a_specified_height_derives_the_width_across_the_ratio() {
    // `height: 90px; aspect-ratio: 16/9`, border-box. Chrome: 160 x 90.
    // The ratio has to work in both directions, not just width -> height.
    let mut layout_box = ratio_image_box(BoxSizing::BorderBox, 16.0 / 9.0);
    layout_box.style.height = Length::Px(90.0);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.border_box().width, 160.0);
    assert_eq!(layout_box.dimensions.border_box().height, 90.0);
}

#[test]
fn two_specified_sizes_outrank_the_aspect_ratio() {
    // `width: 160px; height: 200px; aspect-ratio: 16/9`, border-box.
    // Chrome: 160 x 200 — the ratio does not get a vote.
    let mut layout_box = ratio_image_box(BoxSizing::BorderBox, 16.0 / 9.0);
    layout_box.style.width = Length::Px(160.0);
    layout_box.style.height = Length::Px(200.0);
    layout_box.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(layout_box.dimensions.border_box().width, 160.0);
    assert_eq!(layout_box.dimensions.border_box().height, 200.0);
}

#[test]
fn an_auto_sized_image_keeps_its_natural_width_and_takes_the_ratio_height() {
    // `aspect-ratio: 16/9` with no specified size at all. Chrome:
    // border-box  102.0000 x 57.3750   (ratio spans the border box)
    // content-box 102.0000 x 58.2500   (ratio spans the content box)
    // The natural HEIGHT is discarded in both — that is what "replaces the
    // natural ratio" means, and it is the branch that separates this from
    // a rule that only fires when a size is specified.
    let mut bb = ratio_image_box(BoxSizing::BorderBox, 16.0 / 9.0);
    bb.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(bb.dimensions.border_box().width, 102.0);
    assert_eq!(bb.dimensions.border_box().height, 57.375);

    let mut cb = ratio_image_box(BoxSizing::ContentBox, 16.0 / 9.0);
    cb.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(cb.dimensions.border_box().width, 102.0);
    assert_eq!(cb.dimensions.border_box().height, 58.25);
}

#[test]
fn the_ratio_takes_each_axis_own_decoration() {
    // 3px horizontal and 5px vertical borders, `aspect-ratio: 2/1`.
    // Chrome, all three specified/auto combinations:
    //   border-box  width:160px  -> 160 x 80   (content 154 x 70)
    //   content-box width:160px  -> 166 x 90   (content 160 x 80)
    //   border-box  height:80px  -> 160 x 80   (content 154 x 70)
    //   border-box  auto         -> 106 x 53   (content 100 x 43)
    // Swapping the two decorations passes every symmetric fixture above
    // and fails all four of these.
    let mut w_bb = image_box(asymmetric_ratio_style(BoxSizing::BorderBox, 2.0));
    w_bb.style.width = Length::Px(160.0);
    w_bb.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(w_bb.dimensions.content.width, 154.0);
    assert_eq!(w_bb.dimensions.content.height, 70.0);

    let mut w_cb = image_box(asymmetric_ratio_style(BoxSizing::ContentBox, 2.0));
    w_cb.style.width = Length::Px(160.0);
    w_cb.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(w_cb.dimensions.content.width, 160.0);
    assert_eq!(w_cb.dimensions.content.height, 80.0);

    let mut h_bb = image_box(asymmetric_ratio_style(BoxSizing::BorderBox, 2.0));
    h_bb.style.height = Length::Px(80.0);
    h_bb.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(h_bb.dimensions.content.width, 154.0);
    assert_eq!(h_bb.dimensions.content.height, 70.0);

    let mut auto_bb = image_box(asymmetric_ratio_style(BoxSizing::BorderBox, 2.0));
    auto_bb.layout_image(100.0, 100.0, &containing_1000());
    assert_eq!(auto_bb.dimensions.content.width, 100.0);
    assert_eq!(auto_bb.dimensions.content.height, 43.0);
}

#[test]
fn an_absent_or_degenerate_ratio_leaves_the_natural_one_alone() {
    // The eleven sized tests on images-intrinsic and every other image in
    // the corpus have no `aspect-ratio` at all; none of them may move.
    assert_eq!(
        preferred_ratio_sizes(Some(158.0), None, Some(100.0), None, 2.0, 2.0, true),
        (Some(158.0), None)
    );
    // A ratio that cannot be divided by is not a ratio. `auto` already
    // parses to `None`; these are the values a bad declaration can reach.
    for bad in [0.0, -2.0, f32::NAN, f32::INFINITY] {
        assert_eq!(
            preferred_ratio_sizes(Some(158.0), None, Some(100.0), Some(bad), 2.0, 2.0, true),
            (Some(158.0), None),
            "ratio {bad} must be ignored, not divided by"
        );
    }
    // No specified size and no natural width: nothing to cross the ratio
    // from, so both stay absent rather than becoming zero.
    assert_eq!(
        preferred_ratio_sizes(None, None, None, Some(2.0), 2.0, 2.0, true),
        (None, None)
    );
}

#[test]
fn a_ratio_narrower_than_its_own_decoration_floors_at_zero() {
    // 6px border box, 20px of vertical decoration, ratio 1: the derived
    // border box is 6px and giving 20px back is -14. `replaced_content_size`
    // floors the same way for the same reason — a negative content box is
    // read as a size by everything downstream.
    assert_eq!(
        ratio_cross_content_size(2.0, 4.0, 20.0, 1.0, true, true),
        0.0
    );
    // Nothing to floor in the ordinary case, and content-box never
    // subtracts at all.
    assert_eq!(
        ratio_cross_content_size(158.0, 2.0, 2.0, 16.0 / 9.0, true, true),
        88.0
    );
    assert_eq!(
        ratio_cross_content_size(160.0, 2.0, 2.0, 16.0 / 9.0, true, false),
        90.0
    );
}

#[test]
fn an_auto_size_is_never_reduced_by_the_decoration() {
    // `replaced_content_size` must leave `None` alone: an absent size is
    // the intrinsic one, and subtracting the border from it is exactly
    // the mirror-image bug (an image at natural size measuring 98).
    assert_eq!(replaced_content_size(None, 2.0, true), None);
    assert_eq!(replaced_content_size(Some(200.0), 2.0, true), Some(198.0));
    assert_eq!(replaced_content_size(Some(200.0), 2.0, false), Some(200.0));
    // Decoration wider than the specified border box floors at zero
    // rather than producing a negative content box.
    assert_eq!(replaced_content_size(Some(1.0), 4.0, true), Some(0.0));
}

#[test]
fn test_auto_margins_center_max_width_clamped() {
    // width: auto; max-width: 600px; margin: 0 auto → clamped then centered
    let mut style = ComputedStyle::new();
    style.width = Length::Auto;
    style.max_width = Length::Px(600.0);
    style.margin_left = Length::Auto;
    style.margin_right = Length::Auto;
    let mut layout_box = LayoutBox::new(BoxType::Block, style);
    layout_box.calculate_block_width(&containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 600.0);
    assert_eq!(layout_box.dimensions.margin.left, 200.0);
    assert_eq!(layout_box.dimensions.margin.right, 200.0);
}

#[test]
fn test_auto_margin_single_side_absorbs_free_space() {
    // width: 600px; margin-left: auto; margin-right: 100px
    let mut style = ComputedStyle::new();
    style.width = Length::Px(600.0);
    style.margin_left = Length::Auto;
    style.margin_right = Length::Px(100.0);
    let mut layout_box = LayoutBox::new(BoxType::Block, style);
    layout_box.calculate_block_width(&containing_1000());
    assert_eq!(layout_box.dimensions.margin.left, 300.0);
    assert_eq!(layout_box.dimensions.margin.right, 100.0);
}

#[test]
fn test_auto_margins_zero_when_width_auto() {
    // width: auto fills the containing block; auto margins get nothing
    let mut style = ComputedStyle::new();
    style.width = Length::Auto;
    style.margin_left = Length::Auto;
    style.margin_right = Length::Auto;
    let mut layout_box = LayoutBox::new(BoxType::Block, style);
    layout_box.calculate_block_width(&containing_1000());
    assert_eq!(layout_box.dimensions.content.width, 1000.0);
    assert_eq!(layout_box.dimensions.margin.left, 0.0);
    assert_eq!(layout_box.dimensions.margin.right, 0.0);
}

#[test]
fn test_text_align_center_shifts_inline_box() {
    // Regression: text-align:center must move an inline box (a styled
    // <span>/<a>, so its background/border/padding follow the text) — not
    // only inline-block items. Plain text already self-centers in
    // layout_text; this covers the box origin. (2026-07-08, macOS trench)
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 200.0, 0.0);

    let mut block_style = ComputedStyle::new();
    block_style.text_align = TextAlign::Center;

    // Plain text child stays centered (baseline behavior, must not regress).
    let mut block = LayoutBox::new(BoxType::Block, block_style.clone());
    let mut text_style = ComputedStyle::new();
    text_style.text_align = TextAlign::Center;
    block
        .children
        .push(LayoutBox::new(BoxType::Text("Hi".to_string()), text_style));
    block.layout(&cb);
    let text_x = block.children[0].dimensions.content.x;
    let text_w = block.children[0].dimensions.content.width;
    assert!(
        (text_x - (200.0 - text_w) / 2.0).abs() < 0.5,
        "plain text should stay centered, got x={text_x} w={text_w}"
    );

    // Inline span with an explicit 50px width is centered: (200-50)/2 = 75.
    // An inline-block with `width: 50px` is centred: (200-50)/2 = 75. A
    // plain inline ignores `width` (INLINE-SIZE-IGNORED): empty, it is a
    // zero-width box at the centre, 100. Chrome for Testing 148
    // (docs/diagnostics/2026-11-24/inline_size_ignored_center_cft148.txt):
    // inline-block x=75 w=50; plain span x=100 w=0.
    let mut span_style = ComputedStyle::new();
    span_style.text_align = TextAlign::Center;
    span_style.width = Length::Px(50.0);
    span_style.display = rustkit_css::Display::InlineBlock;
    let mut block2 = LayoutBox::new(BoxType::Block, block_style.clone());
    block2
        .children
        .push(LayoutBox::new(BoxType::Inline, span_style.clone()));
    block2.layout(&cb);
    assert_eq!(
        block2.children[0].dimensions.content.x, 75.0,
        "inline-block box should be centered"
    );
    span_style.display = rustkit_css::Display::Inline;
    let mut block2b = LayoutBox::new(BoxType::Block, block_style.clone());
    block2b
        .children
        .push(LayoutBox::new(BoxType::Inline, span_style));
    block2b.layout(&cb);
    // It is zero-width, as in Chrome. LIMIT, pinned so it is seen: RustKit
    // leaves an EMPTY inline at the line's start (x=0) in a centred line,
    // where Chrome puts it at the centre (100). That is the same box as an
    // empty span with no width, on develop too: row EMPTY-INLINE-ALIGN,
    // not this one's.
    assert_eq!(
        (block2b.children[0].dimensions.content.x, block2b.children[0].dimensions.content.width),
        (0.0, 0.0),
        "a plain inline ignores width (zero-width); its x is the EMPTY-INLINE-ALIGN limit"
    );

    // Realistic <div center><span>Hi</span></div>: the span box and its
    // inner text end up centered about the same point (no double-shift).
    let mut span3 = LayoutBox::new(BoxType::Inline, {
        let mut s = ComputedStyle::new();
        s.text_align = TextAlign::Center;
        s
    });
    let mut inner_style = ComputedStyle::new();
    inner_style.text_align = TextAlign::Center;
    span3
        .children
        .push(LayoutBox::new(BoxType::Text("Hi".to_string()), inner_style));
    let mut block3 = LayoutBox::new(BoxType::Block, block_style.clone());
    block3.children.push(span3);
    block3.layout(&cb);
    let span3 = &block3.children[0];
    let span3_center = span3.dimensions.content.x + span3.dimensions.content.width / 2.0;
    let inner = &span3.children[0];
    let inner_center = inner.dimensions.content.x + inner.dimensions.content.width / 2.0;
    assert!(
        (span3_center - inner_center).abs() < 1.0 && (span3_center - 100.0).abs() < 1.0,
        "span box and inner text should share a center near 100, got box_center={span3_center} text_center={inner_center}"
    );
}

#[test]
fn test_inline_flex_children_share_a_line() {
    // Regression: display:inline-flex is an atomic inline (CSS Display 3
    // §2.4) — siblings flow on one line like inline-block, they don't
    // stack as blocks. Was: flow classification used is_inline_block(),
    // so every inline-flex child got its own line and containers grew
    // ~2x tall, landing bottom borders far below Chrome's.
    // (2026-07-09, macOS trench session 8)
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 500.0, 0.0);

    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    for _ in 0..3 {
        let mut s = ComputedStyle::new();
        s.display = rustkit_css::Display::InlineFlex;
        s.width = Length::Px(100.0);
        s.height = Length::Px(40.0);
        parent.children.push(LayoutBox::new(BoxType::Block, s));
    }
    parent.layout(&cb);

    let ys: Vec<f32> = parent
        .children
        .iter()
        .map(|c| c.dimensions.content.y)
        .collect();
    let xs: Vec<f32> = parent
        .children
        .iter()
        .map(|c| c.dimensions.content.x)
        .collect();
    assert!(
        ys[0] == ys[1] && ys[1] == ys[2],
        "inline-flex siblings must share a line, got ys={ys:?}"
    );
    assert_eq!(
        xs,
        vec![0.0, 100.0, 200.0],
        "boxes should advance horizontally"
    );
    // One line tall = box height + strut descent below the baseline:
    // empty atomic inlines sit ON the baseline (CSS2 §10.8.1), so the
    // strut's descent extends the line box under them — Chrome does the
    // same (a lone 40px inline-block makes its container ~45px tall).
    let expected = 40.0 + parent.inline_strut_descent();
    // Windows: within a pixel. The line box is whole pixels and the strut's descent is not
    // (Chrome 157 on Windows, Arial: 44 for 40 + 3.45). Elsewhere half a pixel, as before.
    let tolerance = if cfg!(windows) { 1.0 } else { 0.5 };
    assert!(
        (parent.dimensions.content.height - expected).abs() < tolerance,
        "parent should be one line tall ({expected}px incl. strut descent), got {}",
        parent.dimensions.content.height
    );

    // Same contract through the margin-collapse path the engine uses.
    let mut parent2 = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    for _ in 0..3 {
        let mut s = ComputedStyle::new();
        s.display = rustkit_css::Display::InlineFlex;
        s.width = Length::Px(100.0);
        s.height = Length::Px(40.0);
        parent2.children.push(LayoutBox::new(BoxType::Block, s));
    }
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    parent2.layout_with_collapse(&cb, &mut mc, &mut fc);
    let ys2: Vec<f32> = parent2
        .children
        .iter()
        .map(|c| c.dimensions.content.y)
        .collect();
    assert!(
        ys2[0] == ys2[1] && ys2[1] == ys2[2],
        "inline-flex siblings must share a line under margin collapse, got ys={ys2:?}"
    );
}

#[test]
fn test_inline_block_border_box_position_and_line_strut() {
    // Two bugs found via the backgrounds y-table (macOS trench, 2026-07-10):
    // 1) a decorated inline-block's content rect was placed where its
    //    BORDER box belongs — border+padding painted up-left of Chrome.
    // 2) a wrapped line of empty inline-blocks advanced by margin-box
    //    height only; Chrome adds the strut's descent below the baseline
    //    (126px rows vs RustKit's 120px on the backgrounds page).
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 460.0, 0.0);

    let mk = || {
        let mut s = ComputedStyle::new();
        s.display = rustkit_css::Display::InlineBlock;
        s.width = Length::Px(200.0);
        s.height = Length::Px(100.0);
        s.margin_top = Length::Px(10.0);
        s.margin_bottom = Length::Px(10.0);
        s.margin_left = Length::Px(10.0);
        s.margin_right = Length::Px(10.0);
        s.border_top_width = Length::Px(2.0);
        s.border_bottom_width = Length::Px(2.0);
        s.border_left_width = Length::Px(2.0);
        s.border_right_width = Length::Px(2.0);
        LayoutBox::new(BoxType::Block, s)
    };
    // 460px container: two 224px margin boxes fit, the third wraps.
    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    for _ in 0..3 {
        parent.children.push(mk());
    }
    parent.layout(&cb);

    // Border box = content minus border: starts at margin offset (10,10),
    // so content sits at margin + border = (12,12).
    let first = &parent.children[0].dimensions;
    assert_eq!(
        (first.content.x, first.content.y),
        (12.0, 12.0),
        "content rect must sit border-width inside the margin-box cursor"
    );
    assert!(
        (first.border_box().x - 10.0).abs() < 0.01
            && (first.border_box().y - 10.0).abs() < 0.01,
        "border box must start at the margin offset, got ({}, {})",
        first.border_box().x,
        first.border_box().y
    );

    // Row 2 starts one full line box down: margin-box height (124) plus
    // the strut descent below the empty inline-blocks' baseline.
    let sd = parent.inline_strut_descent();
    assert!(sd > 0.0, "strut descent must be positive");
    let second_row = &parent.children[2].dimensions;
    let expected_y = 124.0 + sd + 10.0 + 2.0;
    // Windows: within a pixel, as above (the line box is whole pixels, the strut's descent is
    // not). Elsewhere half a pixel, as before.
    let tolerance = if cfg!(windows) { 1.0 } else { 0.5 };
    assert!(
        (second_row.content.y - expected_y).abs() < tolerance,
        "wrapped row must advance by line height incl. strut descent; expected content.y {expected_y}, got {}",
        second_row.content.y
    );
}

/// n53 fixtures: a 16px/24px row (the form-controls `.row`), a 12px
/// inline-block `<label>` of the given text, whitespace, and a bare
/// text input — the page's `label + input` idiom.
fn n53_row_style() -> ComputedStyle {
    let mut s = ComputedStyle::new();
    s.font_family = "system-ui".to_string();
    s.font_size = Length::Px(16.0);
    s.line_height = rustkit_css::LineHeight::Px(24.0);
    s
}

fn n53_label(text: &str) -> LayoutBox {
    let mut s = n53_row_style();
    s.display = rustkit_css::Display::InlineBlock;
    s.width = Length::Px(120.0);
    s.font_size = Length::Px(12.0);
    s.line_height = rustkit_css::LineHeight::Px(18.0);
    let mut label = LayoutBox::new(BoxType::Block, s.clone());
    let mut text_style = s;
    text_style.display = rustkit_css::Display::Inline;
    text_style.width = Length::Auto;
    label
        .children
        .push(LayoutBox::new(BoxType::Text(text.to_string()), text_style));
    label
}

/// A bare control as the engine's UA arm styles it: inline-block, the
/// 13.333px Arial control font, the page's inherited line-height 1.5.
fn n53_control(control: FormControlType) -> LayoutBox {
    let mut s = ComputedStyle::new();
    s.display = rustkit_css::Display::InlineBlock;
    s.font_family = "Arial".to_string();
    s.font_size = Length::Px(13.333);
    s.line_height = rustkit_css::LineHeight::Number(1.5);
    LayoutBox::new(BoxType::FormControl(control), s)
}

#[test]
fn a_border_none_control_paints_no_frame_and_seats_at_its_edge() {
    let frame = |control: LayoutBox| {
        let list = DisplayList::build(&control);
        list.commands
            .iter()
            .find_map(|c| match c {
                DisplayCommand::TextInput { border_width, .. } => Some(*border_width),
                _ => None,
            })
            .expect("a TextInput command")
    };
    // Bare control: the 1px UA frame stand-in.
    let mut bare = n53_text_input();
    bare.dimensions.content = Rect::new(0.0, 0.0, 149.0, 19.0);
    assert_eq!(frame(bare), 1.0);
    // `border: none` (shelf's command input): no frame, no inset.
    let mut none = n53_text_input();
    none.style.border_top_style = rustkit_css::BorderStyle::None;
    none.dimensions.content = Rect::new(0.0, 0.0, 149.0, 19.0);
    assert_eq!(frame(none), 0.0);
}

/// CH2.B18c: an author border width is the painted frame. Chromium 143
/// paints `<input style="border:40px solid red">` with a 40px ring; the
/// painter drew the 1px UA stand-in for any style but `none`, so the
/// real-window `e22_focus_ring` check counted a hairline.
#[test]
fn an_author_border_width_is_the_painted_control_frame() {
    let solid = rustkit_css::BorderStyle::Solid;
    // `border: <w> solid` sets all four sides; `top` then overrides the
    // top side (`border-top: 0` after it) when given.
    let sides = |w: Length, top: Option<Length>| {
        let mut control = n53_text_input();
        let s = &mut control.style;
        s.border_top_width = top.unwrap_or_else(|| w.clone());
        s.border_right_width = w.clone();
        s.border_bottom_width = w.clone();
        s.border_left_width = w;
        s.border_top_style = solid;
        s.border_right_style = solid;
        s.border_bottom_style = solid;
        s.border_left_style = solid;
        control.dimensions.content = Rect::new(0.0, 0.0, 229.0, 99.0);
        let list = DisplayList::build(&control);
        list.commands
            .iter()
            .find_map(|c| match c {
                DisplayCommand::TextInput { border_width, .. } => Some(*border_width),
                _ => None,
            })
            .expect("a TextInput command")
    };
    let frame = |w: Length| sides(w, None);
    // Chromium snaps a border width: 0 < w < 1 paints 1, else floor.
    assert_eq!(frame(Length::Px(0.65)), 1.0, "border: 0.05em solid at 13px");
    assert_eq!(frame(Length::Px(2.5)), 2.0, "border: 2.5px solid");
    // Sides that disagree keep the old 1px frame (one width paints all
    // four; the top side's 0 must not erase the other three).
    assert_eq!(
        sides(Length::Px(1.0), Some(Length::Px(0.0))),
        1.0,
        "border: 1px solid; border-top: 0"
    );
    assert_eq!(frame(Length::Px(40.0)), 40.0, "border: 40px solid");
    assert_eq!(frame(Length::Px(3.0)), 3.0, "border: 3px solid");
    // `border: 0` / `border-width: 0px`: no frame (unitless 0 parses to Px(0)).
    assert_eq!(frame(Length::Px(0.0)), 0.0, "border-width: 0px");
    // Unset (Length::Zero) keeps the 1px UA stand-in.
    assert_eq!(frame(Length::Zero), 1.0, "UA default");
}

/// TEXTINPUT-SPACING: the control's command carries its letter-spacing
/// and word-spacing in px (em against its font size) and its
/// text-transform, for a text field and a textarea; the value stays as
/// typed.
#[test]
fn a_text_control_carries_its_spacing_and_transform() {
    let spacing_of = |control: FormControlType| {
        let mut field = n53_control(control);
        field.style.letter_spacing = Length::Em(0.075);
        field.style.word_spacing = Length::Px(8.0);
        field.style.text_transform = rustkit_css::TextTransform::Uppercase;
        field.dimensions.content = Rect::new(0.0, 0.0, 149.0, 19.0);
        DisplayList::build(&field)
            .commands
            .iter()
            .find_map(|c| match c {
                DisplayCommand::TextInput { value, spacing, .. } => Some((value.clone(), *spacing)),
                _ => None,
            })
            .expect("a TextInput command")
    };
    let want = crate::forms::TextInputSpacing {
        letter_spacing: 0.075 * 13.333,
        word_spacing: 8.0,
        text_transform: rustkit_css::TextTransform::Uppercase,
    };
    let input = FormControlType::TextInput {
        value: "straße".to_string(),
        placeholder: String::new(),
        input_type: "text".to_string(),
        size: 20,
    };
    let area = FormControlType::TextArea { value: "straße".to_string(), placeholder: String::new(), rows: 2, cols: 20 };
    assert_eq!(spacing_of(input), ("straße".to_string(), want));
    assert_eq!(spacing_of(area), ("straße".to_string(), want));
}

#[test]
fn a_password_control_paints_one_bullet_per_character() {
    let mut field = n53_control(FormControlType::TextInput {
        value: "pässword".to_string(),
        placeholder: "Password".to_string(),
        input_type: "password".to_string(),
        size: 20,
    });
    field.dimensions.content = Rect::new(0.0, 0.0, 149.0, 19.0);
    field.focused_caret = Some(3);
    let list = DisplayList::build(&field);
    let (value, placeholder, kind, caret) = list
        .commands
        .iter()
        .find_map(|c| match c {
            DisplayCommand::TextInput {
                value,
                placeholder,
                kind,
                caret_position,
                ..
            } => Some((value.clone(), placeholder.clone(), *kind, *caret_position)),
            _ => None,
        })
        .expect("a TextInput command");
    // Per character, not per byte: the caret index (in characters)
    // still lands between the right two bullets.
    assert_eq!(value, "\u{2022}".repeat(8));
    assert_eq!(kind, TextControlKind::Password);
    assert_eq!(caret, Some(3));
    assert_eq!(placeholder, "Password");
}

#[test]
fn a_list_box_command_carries_its_rows_and_a_drop_down_does_not_become_one() {
    let select = |size: u32, selected: Vec<usize>| {
        let mut b = n53_control(FormControlType::Select {
            options: ["Item 1", "Item 2", "Item 3", "Item 4"]
                .map(String::from)
                .to_vec(),
            selected_index: Some(0),
            size,
            selected,
        });
        let mut cb = Dimensions::default();
        cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
        b.layout(&cb);
        DisplayList::build(&b).commands
    };
    // Three visible rows of 16px in the 50px box layout builds (Chrome
    // CfT-148: options at +1, +17, +33; the fourth is scrolled out).
    let commands = select(3, vec![1, 2]);
    let list_box = commands
        .iter()
        .find_map(|c| match c {
            DisplayCommand::ListBox {
                rect,
                options,
                selected,
                row_height,
                ..
            } => Some((*rect, options.len(), selected.clone(), *row_height)),
            _ => None,
        })
        .expect("a ListBox command");
    assert!((list_box.0.height - 50.0).abs() < 0.01, "{:?}", list_box.0);
    assert!(
        (list_box.3 - 16.0).abs() < 0.01,
        "row height {}",
        list_box.3
    );
    assert_eq!((list_box.1, list_box.2), (4, vec![1, 2]));
    assert!(!commands
        .iter()
        .any(|c| matches!(c, DisplayCommand::TextInput { .. })));

    // size 0 / 1 is a drop-down: its selected label, kind MenuList.
    for size in [0, 1] {
        let commands = select(size, Vec::new());
        assert!(commands.iter().any(|c| matches!(
            c,
            DisplayCommand::TextInput { value, kind: TextControlKind::MenuList, .. }
                if value == "Item 1"
        )));
        assert!(!commands
            .iter()
            .any(|c| matches!(c, DisplayCommand::ListBox { .. })));
    }
}

fn n53_text_input() -> LayoutBox {
    n53_control(FormControlType::TextInput {
        value: String::new(),
        placeholder: "Default size".to_string(),
        input_type: "text".to_string(),
        size: 20,
    })
}

#[test]
fn inline_block_with_text_sits_on_its_last_line_baseline() {
    // form-controls (n53): `label { display: inline-block; width: 120px;
    // font-size: 12px }` beside a bare input in a 16px/24px row. Chrome
    // 148: row 24 tall, label top at +5 (its 12px text's baseline meets
    // the line baseline), input top at +4. RustKit placed the label at
    // the row top (+0) on all twelve rows of the page — the alignment
    // pass skipped every inline-block that had children.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    let mut row = LayoutBox::new(BoxType::Block, n53_row_style());
    row.children.push(n53_label("Text:"));
    row.children.push(LayoutBox::new(
        BoxType::Text(" ".to_string()),
        n53_row_style(),
    ));
    row.children.push(n53_text_input());
    row.layout(&cb);

    let row_top = row.dimensions.content.y;
    let label_top = row.children[0].dimensions.border_box().y - row_top;
    let input_top = row.children[2].dimensions.border_box().y - row_top;
    assert!(
        (label_top - 5.0).abs() <= 1.5,
        "label must sit on the line baseline: Chrome +5, got +{label_top}"
    );
    assert!(
        (input_top - 4.0).abs() <= 2.0,
        "input keeps its hang-model seat: Chrome +4, got +{input_top}"
    );
    assert!(
        (row.dimensions.content.height - 24.0).abs() <= 1.0,
        "row stays one 24px line, got {}",
        row.dimensions.content.height
    );
}

#[test]
fn a_line_with_no_text_member_still_carries_the_strut() {
    // n54: `<label>Text:</label><input>` with NO whitespace between — the
    // same row as above without the text node that used to be the only
    // way the strut reached a line. CSS2 §10.8.1: every line box starts
    // with the container's strut, and its height is the largest extent
    // above the baseline plus the largest below, not the tallest member.
    // Chrome 148: 24; the tallest-member advance built 19 (the input).
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    let mut row = LayoutBox::new(BoxType::Block, n53_row_style());
    row.children.push(n53_label("Text:"));
    row.children.push(n53_text_input());
    row.layout(&cb);

    assert!(
        (row.dimensions.content.height - 24.0).abs() <= 1.0,
        "an inline-block-only row is still one 24px line, got {}",
        row.dimensions.content.height
    );
    let mut with_ws = LayoutBox::new(BoxType::Block, n53_row_style());
    with_ws.children.push(n53_label("Text:"));
    with_ws.children.push(LayoutBox::new(
        BoxType::Text(" ".to_string()),
        n53_row_style(),
    ));
    with_ws.children.push(n53_text_input());
    with_ws.layout(&cb);
    assert!(
        (row.dimensions.content.height - with_ws.dimensions.content.height).abs() <= 0.01,
        "whitespace between the members must not change the line's height: {} vs {}",
        row.dimensions.content.height,
        with_ws.dimensions.content.height
    );
}

// Pixel expectations calibrated on the macOS system font (Core Text
// metrics); on Windows the DirectWrite face has different ascent/descent
// rounding, so the whole-pixel sums differ. Windows expectations are a
// follow-up (hiwave-windows #89).
#[cfg(target_os = "macos")]
#[test]
fn a_line_sums_whole_pixel_ascents_like_blink() {
    // form-controls §5 (n54): the row whose second label wraps to two
    // 18px lines. The line's ascent is that label's last-line baseline,
    // 18 + 13, and the 16px/24px strut hangs 6 below: Chrome 148 builds
    // 37. Raw metrics (13.54 / 5.95) summed to 37.58, and rounding the
    // label's geometric baseline UP built 38.
    assert_eq!(LayoutBox::text_line_box_extents(&n53_row_style()), (18.0, 6.0));
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    let mut row = LayoutBox::new(BoxType::Block, n53_row_style());
    let ws = || LayoutBox::new(BoxType::Text(" ".to_string()), n53_row_style());
    row.children
        .push(n53_control(FormControlType::Checkbox { checked: false }));
    row.children.push(ws());
    row.children.push(n53_label("Checkbox 2 (checked)"));
    row.layout(&cb);
    assert!(
        (row.dimensions.content.height - 37.0).abs() <= 0.05,
        "wrapped-label row: Chrome 37, got {}",
        row.dimensions.content.height
    );
}

#[test]
fn a_fixed_height_button_centres_its_line_about_the_baseline() {
    // form-controls §4 (n54): `button { width: 200px; height: 50px }`
    // alone in a 16px/24px container is a 50px line in Chrome 148 — its
    // label is centred, so ~20px of the box hangs below the baseline and
    // swallows the strut's 6. Seating the label at the box bottom left
    // 5.4 below: the strut poked out and the line read 50.6.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    let mut block = LayoutBox::new(BoxType::Block, n53_row_style());
    let mut button = n53_control(FormControlType::Button {
        label: "Fixed size".to_string(),
        button_type: "button".to_string(),
    });
    button.style.width = Length::Px(200.0);
    button.style.height = Length::Px(50.0);
    block.children.push(button);
    block.layout(&cb);
    assert!(
        (block.dimensions.content.height - 50.0).abs() <= 0.05,
        "fixed 50px button line: Chrome 50, got {}",
        block.dimensions.content.height
    );
}

#[test]
fn a_selects_baseline_is_its_centred_text_line_not_its_bottom_less_the_descent() {
    // chrome.html's mode selector (`select { padding: 8px 12px; border: none; font-size:
    // 13px }`) sits on a line of a 16px block. Chrome for Testing 148.0.7778.216 (win64,
    // Arial; an inline-block marker after the select gives the baseline): the select's
    // baseline is 20 of its 31px (a bare UA select: 14 of 19) -- its label line centred in
    // the box -- so the 16px strut's descent stays inside it and the line is the select's
    // 31 (19). RustKit seated the baseline at the bottom less the text descent (27.71 of
    // 31, 15.71 of 19), the strut hung 0.71 below, and the line read 31.71 (19.71); the
    // whole left sidebar under it carried the 0.71.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 300.0, 0.0);
    let block_style = |px: f32| {
        let mut s = ComputedStyle::new();
        s.font_family = "Arial".to_string();
        s.font_size = Length::Px(px);
        s
    };
    let select = |styled: bool| {
        let mut s = ComputedStyle::new();
        s.display = rustkit_css::Display::InlineBlock;
        s.font_family = "Arial".to_string();
        s.font_size = Length::Px(13.0);
        s.width = Length::Px(195.0);
        if styled {
            s.appearance = rustkit_css::Appearance::None;
            s.padding_top = Length::Px(8.0);
            s.padding_bottom = Length::Px(8.0);
            s.padding_left = Length::Px(12.0);
            s.padding_right = Length::Px(12.0);
            s.padding_v_declared = true;
            s.padding_declared = [true; 4];
            s.border_top_style = BorderStyle::None;
            s.border_right_style = BorderStyle::None;
            s.border_bottom_style = BorderStyle::None;
            s.border_left_style = BorderStyle::None;
            s.border_v_declared = true;
            s.border_declared = [true; 4];
        }
        LayoutBox::new(
            BoxType::FormControl(FormControlType::Select {
                options: vec!["Zen".to_string()],
                selected_index: Some(0),
                size: 0,
                selected: vec![0],
            }),
            s,
        )
    };
    // (block font px, styled select, Chrome's select height, Chrome's line height). In the
    // 24px block the strut's ascent is above the select's: Chrome's line is 28, the select
    // 8px down it with its baseline at 22 (the line from the block's top, not the select's).
    for (block_px, styled, chrome_select, chrome_line) in
        [(16.0, true, 31.0, 31.0), (16.0, false, 19.0, 19.0), (13.0, true, 31.0, 31.0), (24.0, false, 19.0, 28.0)]
    {
        let mut block = LayoutBox::new(BoxType::Block, block_style(block_px));
        block.children.push(select(styled));
        block.layout(&cb);
        let got_select = block.children[0].dimensions.content.height;
        let got_line = block.dimensions.content.height;
        assert!(
            (got_select - chrome_select).abs() <= 0.05,
            "{block_px}px block, styled {styled}: select Chrome {chrome_select}, RustKit {got_select}"
        );
        assert!(
            (got_line - chrome_line).abs() <= 0.05,
            "{block_px}px block, styled {styled}: line Chrome {chrome_line}, RustKit {got_line}"
        );
    }
}

#[test]
fn a_percentage_select_is_never_narrower_than_its_padding_and_border() {
    // chrome.html's collapsed sidebar is `width: 0`; its mode selector is `width: 100%`.
    // Chrome for Testing 148.0.7778.216 (win64, Arial 13px): a select is `box-sizing:
    // border-box`, so its border box is the percentage, floored at its horizontal padding +
    // border, never its intrinsic width -- styled (padding 8px 12px, border none) 24 at 100%
    // or 50% of 0 and at 100% of 10px; padding 8px 4px 8; a bare UA select (1px border) 2.
    // RustKit fell back to the intrinsic width when the percentage resolved to 0 (47, 45, 31)
    // and did not floor a small one (10).
    // `pct` < 0 stands for an author `width: 0`, which parses as `Px(0)` (`Length::Zero` is
    // the unset value): Chrome 24 styled and 2 bare there too.
    let select = |pad_h: Option<f32>, pct: f32| {
        let mut s = ComputedStyle::new();
        s.display = rustkit_css::Display::InlineBlock;
        s.font_family = "Arial".to_string();
        s.font_size = Length::Px(13.0);
        s.width = if pct < 0.0 { Length::Px(0.0) } else { Length::Percent(pct) };
        if let Some(h) = pad_h {
            s.appearance = rustkit_css::Appearance::None;
            s.padding_top = Length::Px(8.0);
            s.padding_bottom = Length::Px(8.0);
            s.padding_left = Length::Px(h);
            s.padding_right = Length::Px(h);
            s.padding_v_declared = true;
            s.padding_declared = [true; 4];
            s.border_top_style = BorderStyle::None;
            s.border_right_style = BorderStyle::None;
            s.border_bottom_style = BorderStyle::None;
            s.border_left_style = BorderStyle::None;
            s.border_v_declared = true;
            s.border_declared = [true; 4];
        }
        LayoutBox::new(
            BoxType::FormControl(FormControlType::Select {
                options: vec!["Zen".to_string()],
                selected_index: Some(0),
                size: 0,
                selected: vec![0],
            }),
            s,
        )
    };
    // (container width, side padding (None = the bare UA select), width %, Chrome's width)
    for (container, pad_h, pct, chrome) in [
        (0.0, Some(12.0), 100.0, 24.0),
        (0.0, None, 100.0, 2.0),
        (0.0, Some(4.0), 100.0, 8.0),
        (10.0, Some(12.0), 100.0, 24.0),
        (0.0, Some(12.0), 50.0, 24.0),
        (300.0, Some(12.0), -1.0, 24.0),
        (300.0, None, -1.0, 2.0),
    ] {
        let mut cb = Dimensions::default();
        cb.content = Rect::new(0.0, 0.0, container, 0.0);
        let mut block = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        block.children.push(select(pad_h, pct));
        block.layout(&cb);
        let got = block.children[0].dimensions.content.width;
        assert!(
            (got - chrome).abs() <= 0.05,
            "{pct}% of {container}px, side padding {pad_h:?}: Chrome {chrome}, RustKit {got}"
        );
    }
}

#[test]
fn a_text_only_line_is_exactly_one_line_height() {
    // The strut and a text member of the container's own font split the
    // SAME line-height about the baseline: summing them must not grow a
    // plain text line by the rounding sliver between a face's ascent +
    // descent and its `normal` line-height.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    for style in [ComputedStyle::new(), n53_row_style()] {
        let mut block = LayoutBox::new(BoxType::Block, style.clone());
        block
            .children
            .push(LayoutBox::new(BoxType::Text("Hi".to_string()), style.clone()));
        block
            .children
            .push(LayoutBox::new(BoxType::Text(" there".to_string()), style));
        block.layout(&cb);
        let lh = block.children[0].get_line_height();
        assert!(
            (block.dimensions.content.height - lh).abs() <= 0.01,
            "two runs on one line are one line-height ({lh}), got {}",
            block.dimensions.content.height
        );
    }
}

// Pixel expectations calibrated on the macOS system font (Core Text
// metrics); on Windows the DirectWrite face has different ascent/descent
// rounding, so the whole-pixel sums differ. Windows expectations are a
// follow-up (hiwave-windows #89).
#[cfg(target_os = "macos")]
#[test]
fn wrapped_inline_block_hangs_the_line_off_its_last_line() {
    // form-controls §5 (n53): `<input type=checkbox> <label>Checkbox 1
    // </label> <input type=checkbox> <label>Checkbox 2 (checked)</label>`
    // in a 120px-label row — the second label wraps to two 18px lines.
    // Chrome 148: the line's baseline is that label's SECOND line's, so
    // the checkboxes (bottom-edge baseline) and the one-line label all
    // sit at +18 from the row top; the wrapped label at +0.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    let mut row = LayoutBox::new(BoxType::Block, n53_row_style());
    let cb_box = || n53_control(FormControlType::Checkbox { checked: false });
    let ws = || LayoutBox::new(BoxType::Text(" ".to_string()), n53_row_style());
    row.children.push(cb_box());
    row.children.push(ws());
    row.children.push(n53_label("Checkbox 1"));
    row.children.push(ws());
    row.children.push(cb_box());
    row.children.push(ws());
    row.children.push(n53_label("Checkbox 2 (checked)"));
    row.layout(&cb);

    let row_top = row.dimensions.content.y;
    let top = |i: usize| row.children[i].dimensions.border_box().y - row_top;
    let wrapped = &row.children[6];
    assert!(
        (wrapped.dimensions.border_box().height - 36.0).abs() <= 1.0,
        "the long label must wrap to two 18px lines, got {}",
        wrapped.dimensions.border_box().height
    );
    assert!(
        top(6).abs() <= 1.0,
        "the wrapped label defines the line's ascent and stays at the top, got +{}",
        top(6)
    );
    for (i, what) in [
        (0, "first checkbox"),
        (2, "one-line label"),
        (4, "second checkbox"),
    ] {
        assert!(
            (top(i) - 18.0).abs() <= 1.5,
            "{what} must hang off the wrapped label's second line: Chrome +18, got +{}",
            top(i)
        );
    }
}

// Pixel expectations calibrated on the macOS system font (Core Text
// metrics); on Windows the DirectWrite face has different ascent/descent
// rounding, so the whole-pixel sums differ. Windows expectations are a
// follow-up (hiwave-windows #89).
#[cfg(target_os = "macos")]
#[test]
fn textarea_alone_on_a_line_hangs_the_strut_descent_below_it() {
    // form-controls §7 (n53): a bare 32px textarea as the only child of a
    // 16px/24px container. Chrome 148 builds a 38px line — the textarea
    // is a scroll container, its baseline is its bottom margin edge, and
    // the strut's descent + half-leading (6px here) hangs below. The hang
    // model built 32 and every section under it slid up by 6.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    let mut block = LayoutBox::new(BoxType::Block, n53_row_style());
    block.children.push(n53_control(FormControlType::TextArea {
        value: String::new(),
        placeholder: "Default textarea".to_string(),
        rows: 2,
        cols: 20,
    }));
    block.layout(&cb);

    let ta = &block.children[0].dimensions;
    assert!(
        (ta.border_box().height - 32.0).abs() <= 1.0,
        "bare two-row textarea stays 32px, got {}",
        ta.border_box().height
    );
    assert!(
        (ta.border_box().y - block.dimensions.content.y).abs() <= 0.5,
        "textarea top is the line top, got +{}",
        ta.border_box().y - block.dimensions.content.y
    );
    let sd = block.inline_strut_descent();
    let expected = 32.0 + sd;
    assert!(
        (block.dimensions.content.height - expected).abs() <= 0.5,
        "line = textarea + strut descent ({expected}; Chrome 38), got {}",
        block.dimensions.content.height
    );
}

/// R1 on #1090 (MED): `set_wrapped_pitch` writes the pitch into the
/// run's height, so a second visit to the same run (a parent's inline
/// loop over a child that was not laid out again) must read the run's
/// own line height back out of it, not divide the grown height again.
/// A two-line 16px run in a line whose strut is taller: 20 + 30 the
/// first time, and the same every time after.
#[test]
fn set_wrapped_pitch_gives_the_same_height_on_every_visit() {
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(16.0);
    style.line_height = rustkit_css::LineHeight::Px(20.0);
    let mut run = LayoutBox::new(BoxType::Text("aaa bbb".to_string()), style);
    let line = |text: &str| TextLine { text: text.to_string(), width: 30.0, x_offset: 0.0, justify_space: 0.0 };
    run.text_lines = Some(vec![line("aaa"), line("bbb")]);
    run.dimensions.content.height = 40.0;
    // A strut of 22 above and 8 below the baseline: a 30px line box.
    let strut = (22.0, 8.0);
    let first = LayoutBox::set_wrapped_pitch(&mut run, strut).expect("the run wrapped");
    let height = run.dimensions.content.height;
    assert_eq!((first.1, first.2), (20.0, 30.0), "line height 20, pitch 30");
    assert_eq!(height, 50.0, "one line of its own height and one pitch");
    for visit in 2..5 {
        let again = LayoutBox::set_wrapped_pitch(&mut run, strut).expect("the run wrapped");
        assert_eq!((again.1, again.2), (20.0, 30.0), "visit {visit}: the same line height and pitch");
        assert_eq!(run.dimensions.content.height, height, "visit {visit}: the same height");
    }
    // A smaller strut later takes the pitch back off.
    LayoutBox::set_wrapped_pitch(&mut run, (0.0, 0.0));
    assert_eq!(run.text_line_pitch, None);
    assert_eq!(run.dimensions.content.height, 40.0);
}

#[test]
fn bare_control_widths_match_chrome() {
    // n53 form-controls y-table vs Chrome 148 at the UA control font:
    // text input 153 (SET4: content 145 + 2px UA padding + 2px UA
    // border each side; CfT 148, was 149, before that the 12em blob,
    // 160); textarea cols=20 178 and
    // cols=40 338 (0.6em per col + 18 border/scrollbar gutter; was 160 /
    // 320); a listbox is its widest option + 2 (39 for "Item 4"; was
    // 133), a dropdown its widest option + 24 (137 for "A longer option
    // text", 60 for "Select"; was 133).
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 736.0, 0.0);
    let width = |mut b: LayoutBox| {
        b.layout(&cb);
        b.dimensions.border_box().width
    };
    let w = width(n53_text_input());
    assert!(
        (w - 153.0).abs() <= 0.5,
        "bare text input width: Chrome 153, got {w}"
    );

    let ta = |cols: u32| {
        n53_control(FormControlType::TextArea {
            value: String::new(),
            placeholder: String::new(),
            rows: 2,
            cols,
        })
    };
    let w20 = width(ta(20));
    let w40 = width(ta(40));
    assert!(
        (w20 - 178.0).abs() <= 1.0,
        "textarea cols=20: Chrome 178, got {w20}"
    );
    assert!(
        (w40 - 338.0).abs() <= 1.0,
        "textarea cols=40: Chrome 338, got {w40}"
    );

    let sel = |options: &[&str], size: u32| {
        n53_control(FormControlType::Select {
            options: options.iter().map(|o| o.to_string()).collect(),
            selected_index: None,
            size,
            selected: Vec::new(),
        })
    };
    let listbox = width(sel(&["Item 1", "Item 2", "Item 3", "Item 4"], 3));
    assert!(
        (listbox - 39.0).abs() <= 3.0,
        "listbox = widest option + 2: Chrome 39, got {listbox}"
    );
    let dropdown = width(sel(&["Option 1", "Option 2", "A longer option text"], 0));
    assert!(
        (dropdown - 137.0).abs() <= 2.0,
        "dropdown = widest option + 24: Chrome 137, got {dropdown}"
    );
    let short = width(sel(&["Select"], 0));
    assert!(
        (short - 60.0).abs() <= 3.0,
        "dropdown 'Select': Chrome 60, got {short}"
    );
}

#[test]
fn a_shrink_to_fit_box_is_as_wide_as_its_spaced_text() {
    // new_tab's logo: "HIWAVE" at 48px with `letter-spacing: 0.5rem`
    // inside an inline-block. The intrinsic width left the spacing out,
    // so the box was 48px narrower than the line laid out in it
    // (165.66 against Chrome's 214.80).
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 1280.0, 0.0);

    // The box is an inline-block in a block, or an item of a flex row,
    // through `layout()` or the collapse path the engine's page layout
    // runs.
    for flex_item in [false, true] {
        for collapse_path in [false, true] {
            let width_with = |letter_spacing: Length, word_spacing: Length, text: &str| {
                let mut text_style = ComputedStyle::new();
                text_style.font_family = "Helvetica".to_string();
                text_style.font_size = Length::Px(48.0);
                text_style.letter_spacing = letter_spacing;
                text_style.word_spacing = word_spacing;

                let mut wrapper_style = text_style.clone();
                let mut parent_style = ComputedStyle::new();
                if flex_item {
                    parent_style.display = rustkit_css::Display::Flex;
                } else {
                    wrapper_style.display = rustkit_css::Display::InlineBlock;
                }
                let mut wrapper = LayoutBox::new(BoxType::Block, wrapper_style);
                wrapper
                    .children
                    .push(LayoutBox::new(BoxType::Text(text.to_string()), text_style));

                let mut parent = LayoutBox::new(BoxType::Block, parent_style);
                parent.children.push(wrapper);
                if collapse_path {
                    let mut mc = MarginCollapseContext::new();
                    let mut fc = FloatContext::new();
                    parent.layout_with_collapse(&cb, &mut mc, &mut fc);
                } else {
                    parent.layout(&cb);
                }
                parent.children[0].dimensions.content.width
            };
            let case = format!("flex_item={flex_item} collapse_path={collapse_path}");

            let plain = width_with(Length::Zero, Length::Zero, "HIWAVE");
            assert!(plain > 100.0, "{case}: sanity: {plain}");
            // Six letters, 8px after each.
            let px = width_with(Length::Px(8.0), Length::Zero, "HIWAVE");
            assert!(
                (px - (plain + 48.0)).abs() < 0.01,
                "{case}: px: {px} vs {plain} + 48"
            );
            let rem = width_with(Length::Rem(0.5), Length::Zero, "HIWAVE");
            assert!(
                (rem - (plain + 48.0)).abs() < 0.01,
                "{case}: rem: {rem} vs {plain} + 48"
            );
            // `word-spacing` widens each space.
            let words = width_with(Length::Zero, Length::Zero, "HI WAVE");
            let spaced = width_with(Length::Zero, Length::Px(10.0), "HI WAVE");
            assert!(
                (spaced - (words + 10.0)).abs() < 0.01,
                "{case}: word: {spaced} vs {words} + 10"
            );
        }
    }
}

#[test]
fn test_inline_block_auto_width_shrinks_to_fit() {
    // CSS2 §10.3.9: an atomic inline with width:auto shrinks to its
    // content, it does not fill the containing block. Found on the
    // about page (n39): span#versionBadge (inline-block, padding 4/12,
    // border 1) measured 672px wide vs Chrome's 104.6 — width:auto took
    // the block fill path, and text-align:center then centered the text
    // INSIDE the full-width badge instead of the badge itself.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 672.0, 0.0);

    let mut parent_style = ComputedStyle::new();
    parent_style.text_align = TextAlign::Center;
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut badge_style = ComputedStyle::new();
    badge_style.display = rustkit_css::Display::InlineBlock;
    badge_style.padding_left = Length::Px(12.0);
    badge_style.padding_right = Length::Px(12.0);
    badge_style.border_left_width = Length::Px(1.0);
    badge_style.border_right_width = Length::Px(1.0);
    let mut badge = LayoutBox::new(BoxType::Block, badge_style);

    // Content stands in for a text run via an explicit-width block:
    // preferred (max-content) = 80.
    let mut inner_style = ComputedStyle::new();
    inner_style.width = Length::Px(80.0);
    inner_style.height = Length::Px(17.0);
    badge
        .children
        .push(LayoutBox::new(BoxType::Block, inner_style));
    parent.children.push(badge);

    parent.layout(&cb);

    let d = &parent.children[0].dimensions;
    assert!(
        (d.content.width - 80.0).abs() < 0.01,
        "auto-width inline-block must shrink to content (80), got {}",
        d.content.width
    );
    // Border box = 80 + 24 padding + 2 border = 106; text-align:center
    // on the parent centers the BOX: x = (672 - 106) / 2 = 283.
    let bb = d.border_box();
    assert!(
        (bb.width - 106.0).abs() < 0.01,
        "border box must be 106, got {}",
        bb.width
    );
    assert!(
        (bb.x - 283.0).abs() < 0.5,
        "centered inline-block border box must sit at x=283, got {}",
        bb.x
    );
}

#[test]
fn test_inline_block_auto_width_floors_at_min_content() {
    // Shrink-to-fit = min(max(preferred_min, available), preferred):
    // a container narrower than min-content does not crush the box.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 50.0, 0.0);

    let mut badge_style = ComputedStyle::new();
    badge_style.display = rustkit_css::Display::InlineBlock;
    badge_style.padding_left = Length::Px(12.0);
    badge_style.padding_right = Length::Px(12.0);
    let mut badge = LayoutBox::new(BoxType::Block, badge_style);
    let mut inner_style = ComputedStyle::new();
    inner_style.width = Length::Px(80.0);
    badge
        .children
        .push(LayoutBox::new(BoxType::Block, inner_style));

    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    parent.children.push(badge);
    parent.layout(&cb);

    let d = &parent.children[0].dimensions;
    assert!(
        (d.content.width - 80.0).abs() < 0.01,
        "inline-block must not shrink below min-content (80), got {}",
        d.content.width
    );
}

