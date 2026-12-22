use super::*;

#[test]
fn test_margin_collapse_positive() {
    let mut ctx = MarginCollapseContext::new();
    ctx.add_margin(10.0);
    ctx.add_margin(20.0);
    assert_eq!(ctx.resolve(), 20.0); // Max of positive margins
}

#[test]
fn test_margin_collapse_negative() {
    let mut ctx = MarginCollapseContext::new();
    ctx.add_margin(-10.0);
    ctx.add_margin(-20.0);
    assert_eq!(ctx.resolve(), -20.0); // Min of negative margins
}

#[test]
fn test_margin_collapse_mixed() {
    let mut ctx = MarginCollapseContext::new();
    ctx.add_margin(20.0);
    ctx.add_margin(-10.0);
    assert_eq!(ctx.resolve(), 10.0); // Sum of max positive and min negative
}

#[test]
fn test_abspos_sibling_does_not_swallow_block_margin() {
    // <div A height:30 margin-bottom:16> <div B position:absolute> <div C>
    // C must sit at A.bottom + 16, and B's static position must land at
    // the same y (CSS 2.1 §8.3.1: out-of-flow boxes do not participate in
    // margin collapsing). The regression: B resolved the pending margin
    // through the parent's live context for its own static position, then
    // reset it — so C landed at A.bottom + 0 (lba001: red line above the
    // green rect).
    let mut a_style = ComputedStyle::new();
    a_style.height = Length::Px(30.0);
    a_style.margin_bottom = Length::Px(16.0);
    let a = LayoutBox::new(BoxType::Block, a_style);

    let mut b_style = ComputedStyle::new();
    b_style.width = Length::Px(100.0);
    b_style.height = Length::Px(60.0);
    let b = LayoutBox::with_position(BoxType::Block, b_style, Position::Absolute);

    let mut c_style = ComputedStyle::new();
    c_style.height = Length::Px(10.0);
    let c = LayoutBox::new(BoxType::Block, c_style);

    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.children = vec![a, b, c];

    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 1000.0, 0.0);
    let mut margin_context = MarginCollapseContext::new();
    let mut float_context = FloatContext::new();
    root.layout_with_collapse(&cb, &mut margin_context, &mut float_context);

    assert_eq!(root.children[0].dimensions.content.y, 0.0);
    assert_eq!(
        root.children[2].dimensions.content.y, 46.0,
        "in-flow C must still get A's 16px bottom margin with an abspos sibling between"
    );
    assert_eq!(
        root.children[1].dimensions.content.y, 46.0,
        "abspos B's static position includes the pending margin it would have had in flow"
    );
}

#[test]
fn dashed_border_matches_blinks_dash_gap_selection() {
    // backgrounds test 3: 10px dashed on a 200x100 border box. Chrome:
    // top side 7 dashes of 20 with 10px gaps (7*20 + 6*10 = 200), left
    // side 4 dashes of 20 with gaps of 20/3.
    use rustkit_css::BorderStyle::{Dashed, Solid};
    assert_eq!(border_dash_pattern(Dashed, 10.0, 200.0), Some((20.0, 10.0)));
    let (dash, gap) = border_dash_pattern(Dashed, 10.0, 100.0).unwrap();
    assert_eq!(dash, 20.0);
    assert!((gap - 20.0 / 3.0).abs() < 1e-4, "gap {}", gap);
    assert_eq!(border_dash_pattern(Solid, 10.0, 200.0), None);
    assert_eq!(border_dash_pattern(Dashed, 10.0, 40.0), None, "too short: solid");

    let mut style = ComputedStyle::new();
    style.border_top_style = Dashed;
    style.border_top_color = Color::from_rgb(51, 51, 51);
    let mut b = LayoutBox::new(BoxType::Block, style);
    b.dimensions.content = Rect::new(10.0, 10.0, 180.0, 80.0);
    b.dimensions.border = EdgeSizes { top: 10.0, right: 0.0, bottom: 0.0, left: 10.0 };
    let list = DisplayList::build(&b);
    let top_dashes = list
        .commands
        .iter()
        .filter(|c| {
            matches!(c, DisplayCommand::SolidColor(_, r)
                if r.y == 0.0 && r.height == 10.0 && r.width == 20.0)
        })
        .count();
    assert_eq!(top_dashes, 7);
}

#[test]
fn test_float_context() {
    let mut ctx = FloatContext::new();

    // Add a left float
    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));

    // Check available width at y=25 (within float)
    let (left, right) = ctx.available_width(25.0, 500.0);
    assert_eq!(left, 100.0); // Left edge is after the float
    assert_eq!(right, 500.0); // Right edge is container width

    // Check available width at y=60 (below float)
    let (left, right) = ctx.available_width(60.0, 500.0);
    assert_eq!(left, 0.0); // No float at this y
    assert_eq!(right, 500.0);
}

#[test]
fn test_float_clear() {
    let mut ctx = FloatContext::new();

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));
    ctx.add_right(Rect::new(400.0, 0.0, 100.0, 80.0));

    assert_eq!(ctx.clear(Clear::Left), 50.0);
    assert_eq!(ctx.clear(Clear::Right), 80.0);
    assert_eq!(ctx.clear(Clear::Both), 80.0);
    assert_eq!(ctx.clear(Clear::None), 0.0);
}

#[test]
fn test_float_clear_all() {
    let mut ctx = FloatContext::new();
    assert_eq!(ctx.clear_all(), 0.0);

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));
    assert_eq!(ctx.clear_all(), 50.0);

    ctx.add_right(Rect::new(400.0, 0.0, 100.0, 80.0));
    assert_eq!(ctx.clear_all(), 80.0);
}

#[test]
fn test_float_find_position_left() {
    let mut ctx = FloatContext::new();
    let container_width = 500.0;

    // First float should go to left edge
    let (x, y) = ctx.find_float_position(Float::Left, 100.0, 50.0, 0.0, container_width);
    assert_eq!(x, 0.0);
    assert_eq!(y, 0.0);

    // Add the float
    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));

    // Second float should stack beside or below
    let (x2, y2) = ctx.find_float_position(Float::Left, 100.0, 50.0, 0.0, container_width);
    // Should be to the right of first float
    assert_eq!(x2, 100.0);
    assert_eq!(y2, 0.0);
}

#[test]
fn test_float_find_position_right() {
    let mut ctx = FloatContext::new();
    let container_width = 500.0;

    // First right float should go to right edge
    let (x, y) = ctx.find_float_position(Float::Right, 100.0, 50.0, 0.0, container_width);
    assert_eq!(x, 400.0); // 500 - 100
    assert_eq!(y, 0.0);

    // Add the float
    ctx.add_right(Rect::new(400.0, 0.0, 100.0, 50.0));

    // Second right float should stack beside or below
    let (x2, y2) = ctx.find_float_position(Float::Right, 100.0, 50.0, 0.0, container_width);
    // Should be to the left of first float
    assert_eq!(x2, 300.0);
    assert_eq!(y2, 0.0);
}

#[test]
fn test_float_available_rect() {
    let mut ctx = FloatContext::new();
    let container_width = 500.0;

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));
    ctx.add_right(Rect::new(400.0, 0.0, 100.0, 50.0));

    // Available rect at y=0 should be between floats
    let (x, width) = ctx.available_rect(0.0, 25.0, container_width);
    assert_eq!(x, 100.0);
    assert_eq!(width, 300.0);

    // Available rect at y=60 (below both floats) should be full width
    let (x2, width2) = ctx.available_rect(60.0, 10.0, container_width);
    assert_eq!(x2, 0.0);
    assert_eq!(width2, 500.0);
}

#[test]
fn test_float_has_floats_at() {
    let mut ctx = FloatContext::new();

    ctx.add_left(Rect::new(0.0, 10.0, 100.0, 50.0));

    assert!(!ctx.has_floats_at(0.0));
    assert!(!ctx.has_floats_at(5.0));
    assert!(ctx.has_floats_at(10.0));
    assert!(ctx.has_floats_at(30.0));
    assert!(ctx.has_floats_at(59.0));
    assert!(!ctx.has_floats_at(60.0));
}

#[test]
fn test_float_fits() {
    let mut ctx = FloatContext::new();
    let container_width = 500.0;

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));

    // Should fit to the right of existing float
    assert!(ctx.float_fits(100.0, 0.0, 100.0, 50.0, container_width));

    // Should not fit overlapping existing float
    assert!(!ctx.float_fits(50.0, 25.0, 100.0, 50.0, container_width));

    // Should fit below existing float
    assert!(ctx.float_fits(0.0, 50.0, 100.0, 50.0, container_width));

    // Should not fit outside container
    assert!(!ctx.float_fits(450.0, 0.0, 100.0, 50.0, container_width));
}

#[test]
fn test_float_floats_in_range() {
    let mut ctx = FloatContext::new();

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));
    ctx.add_right(Rect::new(400.0, 30.0, 100.0, 50.0));

    // Range that includes both floats
    let floats = ctx.floats_in_range(0.0, 80.0);
    assert_eq!(floats.len(), 2);

    // Range that only includes left float
    let floats = ctx.floats_in_range(0.0, 25.0);
    assert_eq!(floats.len(), 1);
    assert_eq!(floats[0].float_type, Float::Left);

    // Range below all floats
    let floats = ctx.floats_in_range(100.0, 150.0);
    assert!(floats.is_empty());
}

#[test]
fn test_float_remove_floats_above() {
    let mut ctx = FloatContext::new();

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));
    ctx.add_left(Rect::new(0.0, 100.0, 100.0, 50.0));
    ctx.add_right(Rect::new(400.0, 0.0, 100.0, 30.0));

    assert_eq!(ctx.float_count(), 3);

    // Remove floats that end above y=50
    ctx.remove_floats_above(50.0);
    assert_eq!(ctx.float_count(), 1); // Only the second left float remains
}

#[test]
fn test_float_is_empty() {
    let mut ctx = FloatContext::new();
    assert!(ctx.is_empty());

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));
    assert!(!ctx.is_empty());
}

#[test]
fn test_float_count() {
    let mut ctx = FloatContext::new();
    assert_eq!(ctx.float_count(), 0);

    ctx.add_left(Rect::new(0.0, 0.0, 100.0, 50.0));
    assert_eq!(ctx.float_count(), 1);

    ctx.add_right(Rect::new(400.0, 0.0, 100.0, 50.0));
    assert_eq!(ctx.float_count(), 2);
}

#[test]
fn test_rects_overlap() {
    let a = Rect::new(0.0, 0.0, 100.0, 100.0);

    // Overlapping
    assert!(rects_overlap(&a, &Rect::new(50.0, 50.0, 100.0, 100.0)));

    // Adjacent (not overlapping)
    assert!(!rects_overlap(&a, &Rect::new(100.0, 0.0, 100.0, 100.0)));
    assert!(!rects_overlap(&a, &Rect::new(0.0, 100.0, 100.0, 100.0)));

    // No overlap
    assert!(!rects_overlap(&a, &Rect::new(200.0, 200.0, 100.0, 100.0)));
}

#[test]
fn test_position_offsets() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::with_position(BoxType::Block, style, Position::Relative);
    layout_box.set_offsets(Some(10.0), None, None, Some(20.0));

    assert_eq!(layout_box.offsets.top, Some(10.0));
    assert_eq!(layout_box.offsets.left, Some(20.0));
    assert_eq!(layout_box.offsets.right, None);
    assert_eq!(layout_box.offsets.bottom, None);
}

/// linkedin's skip link: `position: absolute; top: -100vh` parks it one
/// viewport above the page until it takes focus. The engine's offset
/// transfer only pre-resolves px/em/rem, so a `vh` offset read as `auto`
/// and the link painted at its static position over the header. Viewport
/// units and `calc()` offsets resolve at layout time, on both entry
/// points.
#[test]
fn viewport_unit_and_calc_offsets_position_an_abspos_box() {
    for collapse_path in [false, true] {
        let mut link_style = ComputedStyle::new();
        link_style.position = rustkit_css::Position::Absolute;
        link_style.top = Some(Length::Vh(-100.0));
        link_style.left = Some(Length::Vw(10.0));
        link_style.width = Length::Px(100.0);
        link_style.height = Length::Px(20.0);
        let mut link = LayoutBox::new(BoxType::Block, link_style);
        link.position = Position::Absolute;

        let mut badge_style = ComputedStyle::new();
        badge_style.position = rustkit_css::Position::Absolute;
        badge_style.top = Some(calc_sum("calc(50vh - 10px)"));
        badge_style.left = Some(Length::Px(0.0));
        badge_style.width = Length::Px(10.0);
        badge_style.height = Length::Px(10.0);
        let mut badge = LayoutBox::new(BoxType::Block, badge_style);
        badge.position = Position::Absolute;

        let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        root.children.push(link);
        root.children.push(badge);
        root.set_viewport(1280.0, 800.0);
        let cb = Dimensions {
            content: Rect::new(0.0, 0.0, 1280.0, 800.0),
            ..Default::default()
        };
        if collapse_path {
            let mut mc = MarginCollapseContext::new();
            let mut fc = FloatContext::new();
            root.layout_with_collapse(&cb, &mut mc, &mut fc);
        } else {
            root.layout(&cb);
        }

        // Offsets are measured from the root's padding box, wherever the
        // entry point stacked the root.
        let origin = root.dimensions.content;
        let link = &root.children[0].dimensions.content;
        assert_eq!(
            (link.x - origin.x, link.y - origin.y),
            (128.0, -800.0),
            "collapse_path={collapse_path}: left 10vw / top -100vh"
        );
        let badge = &root.children[1].dimensions.content;
        assert_eq!(
            badge.y - origin.y,
            390.0,
            "collapse_path={collapse_path}: top calc(50vh - 10px)"
        );
    }
}


/// The containing block a flow child is handed carries the parent's
/// CURSOR in `content.height` (the static-position trick), so a
/// percentage height read 0 and `calculate_block_height` fell back to the
/// VIEWPORT. websuite/micro/rounded-corners test 7 is the corpus
/// instance: `.test-box { height: 100px }` holding
/// `.inner { height: 100% }` came out 1000 — the case's viewport height —
/// against Chrome's 100, the largest single geometry error in the 26-case
/// corpus. T-RED without the fix: 1000.
#[test]
fn a_percentage_height_child_resolves_against_its_definite_parent() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(150.0);
    parent_style.height = Length::Px(100.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut inner_style = ComputedStyle::new();
    inner_style.width = Length::Percent(100.0);
    inner_style.height = Length::Percent(100.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, inner_style));
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);

    let inner = &parent.children[0];
    assert_eq!(
        inner.dimensions.content.height, 100.0,
        "height:100% of a 100px parent is 100"
    );
    assert!(
        (inner.dimensions.content.height - 1000.0).abs() > 0.5,
        "it must not be the viewport height"
    );
    assert_eq!(inner.dimensions.content.width, 150.0);
    assert_eq!(
        parent.dimensions.content.height, 100.0,
        "the parent keeps its own specified height"
    );
}

/// The same box inside an INLINE-BLOCK, which is the shape the corpus
/// actually has (`.test-box { display: inline-block; height: 100px }`).
/// The inline-block branch builds its own containing block with
/// `content.height = 0` before laying the child out, so it needs the
/// definite height passed explicitly too.
#[test]
fn a_percentage_height_child_of_an_inline_block_takes_the_inline_blocks_height() {
    let mut wrapper_style = ComputedStyle::new();
    wrapper_style.width = Length::Px(900.0);
    let mut wrapper = LayoutBox::new(BoxType::Block, wrapper_style);

    let mut box_style = ComputedStyle::new();
    box_style.display = rustkit_css::Display::InlineBlock;
    box_style.width = Length::Px(150.0);
    box_style.height = Length::Px(100.0);
    let mut test_box = LayoutBox::new(BoxType::Block, box_style);

    let mut inner_style = ComputedStyle::new();
    inner_style.width = Length::Percent(100.0);
    inner_style.height = Length::Percent(100.0);
    test_box
        .children
        .push(LayoutBox::new(BoxType::Block, inner_style));
    wrapper.children.push(test_box);
    wrapper.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    wrapper.layout_with_collapse(&viewport, &mut mc, &mut fc);

    let inner = &wrapper.children[0].children[0];
    assert_eq!(inner.dimensions.content.height, 100.0);
    assert_eq!(
        wrapper.children[0].dimensions.content.height, 100.0,
        "the inline-block keeps its own height"
    );
}

/// `box-sizing: border-box` on the parent: the specified 100px is the
/// BORDER box, so the content box a percentage child fills is
/// 100 - padding - border. A fix that handed the child the specified
/// length instead of the content height reads 100 here.
#[test]
fn a_percentage_height_child_fills_a_border_box_parents_content_box() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(150.0);
    parent_style.height = Length::Px(100.0);
    parent_style.box_sizing = BoxSizing::BorderBox;
    parent_style.padding_top = Length::Px(8.0);
    parent_style.padding_bottom = Length::Px(8.0);
    parent_style.border_top_width = Length::Px(2.0);
    parent_style.border_bottom_width = Length::Px(2.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut inner_style = ComputedStyle::new();
    inner_style.height = Length::Percent(50.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, inner_style));
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);

    assert_eq!(parent.dimensions.content.height, 80.0);
    assert_eq!(
        parent.children[0].dimensions.content.height, 40.0,
        "50% of the parent's 80px CONTENT box"
    );
}

/// The boundary the fix must not cross: an auto-height parent's height
/// DOES depend on its children, so it hands them no definite base and
/// keeps its content height. A fix that handed children a base of 0
/// (or the cursor) would collapse this parent to 0.
#[test]
fn an_auto_height_parent_still_takes_its_childrens_flow() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(150.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut inner_style = ComputedStyle::new();
    inner_style.height = Length::Px(37.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, inner_style));
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);
    assert_eq!(parent.dimensions.content.height, 37.0);
    assert_eq!(parent.children[0].dimensions.content.height, 37.0);
}

/// The other half of the containing block's double duty: `content.height`
/// on the child's containing block is still the parent's FLOW CURSOR, so
/// two children of a definite-height parent stack instead of overlapping.
/// A fix that overwrote the cursor with the definite height would lay the
/// second child at the parent's bottom edge.
#[test]
fn a_definite_height_parent_still_stacks_its_children_on_the_cursor() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(150.0);
    parent_style.height = Length::Px(100.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    for _ in 0..2 {
        let mut kid_style = ComputedStyle::new();
        kid_style.height = Length::Percent(25.0);
        parent
            .children
            .push(LayoutBox::new(BoxType::Block, kid_style));
    }
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);

    let top = parent.dimensions.content.y;
    assert_eq!(parent.children[0].dimensions.content.height, 25.0);
    assert_eq!(parent.children[1].dimensions.content.height, 25.0);
    assert_eq!(parent.children[0].dimensions.content.y, top);
    assert_eq!(
        parent.children[1].dimensions.content.y,
        top + 25.0,
        "the second child stacks on the cursor, not on the definite height"
    );
}

/// The rule, not the example: a parent whose own height is a PERCENTAGE
/// of a definite grandparent is itself definite, so the chain resolves
/// all the way down. A helper that only answered for `Length::Px` would
/// leave this child on the viewport fallback, and every guard written
/// against the 100px example would stay green.
#[test]
fn a_percentage_height_chain_resolves_through_a_percentage_parent() {
    let mut grand_style = ComputedStyle::new();
    grand_style.width = Length::Px(150.0);
    grand_style.height = Length::Px(200.0);
    let mut grand = LayoutBox::new(BoxType::Block, grand_style);

    let mut parent_style = ComputedStyle::new();
    parent_style.height = Length::Percent(50.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut child_style = ComputedStyle::new();
    child_style.height = Length::Percent(50.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, child_style));
    grand.children.push(parent);
    grand.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    grand.layout(&viewport);

    assert_eq!(grand.children[0].dimensions.content.height, 100.0);
    assert_eq!(
        grand.children[0].children[0].dimensions.content.height,
        50.0,
        "50% of the parent's used 100px, not of the viewport"
    );
}

/// CSS 2.1 §10.5: an auto-height parent's height depends on its
/// children, so a percentage `height` child computes to `auto` — Chrome
/// gives it its content height, 0 here. It used to take the viewport
/// fallback (1000); x.com's `min-h-[440px] > h-full` login column came
/// out 800px tall that way.
#[test]
fn an_auto_height_parent_hands_its_percentage_child_no_definite_base() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(150.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut child_style = ComputedStyle::new();
    child_style.height = Length::Percent(100.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, child_style));
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);
    assert_eq!(
        parent.children[0].dimensions.content.height, 0.0,
        "a percentage under an auto-height parent is `auto`, not the viewport"
    );
}

/// The inline-block branch builds its own containing block with
/// `content.height = 0`, so an inline-block whose OWN height is a
/// percentage has nothing to resolve against unless the parent's definite
/// height is passed alongside it. The 100px-inline-block guard above
/// cannot see this: a box with a `Px` height answers for its children
/// whatever base it was handed.
#[test]
fn a_percentage_height_inline_block_resolves_against_its_definite_parent() {
    let mut wrapper_style = ComputedStyle::new();
    wrapper_style.width = Length::Px(900.0);
    wrapper_style.height = Length::Px(120.0);
    let mut wrapper = LayoutBox::new(BoxType::Block, wrapper_style);

    let mut box_style = ComputedStyle::new();
    box_style.display = rustkit_css::Display::InlineBlock;
    box_style.width = Length::Px(150.0);
    box_style.height = Length::Percent(50.0);
    wrapper
        .children
        .push(LayoutBox::new(BoxType::Block, box_style));
    wrapper.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    wrapper.layout_with_collapse(&viewport, &mut mc, &mut fc);

    assert_eq!(
        wrapper.children[0].dimensions.content.height, 60.0,
        "50% of the wrapper's 120px, not of the viewport"
    );
}

fn calc_sum(value: &str) -> Length {
    rustkit_css::parse_length(value).unwrap_or_else(|| panic!("{value} did not parse"))
}

/// chrome_rustkit's `.sidebar`: `position: absolute; top: 84px;
/// height: calc(100% - 84px)` in a 1280x100 chrome strip. Chrome gives it
/// 16px. RustKit gave it 203 — its content height — because
/// `calc(100% - 84px)` did not parse, so the declaration was dropped and
/// the height was `auto`.
#[test]
fn a_calc_height_resolves_against_its_parents_definite_height() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(1280.0);
    parent_style.height = Length::Px(100.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut child_style = ComputedStyle::new();
    child_style.width = Length::Px(220.0);
    child_style.height = calc_sum("calc(100% - 84px)");
    let mut child = LayoutBox::new(BoxType::Block, child_style);
    // Content taller than the calc asks for, so an `auto` fallback is
    // visibly different from the resolved value rather than coincidentally
    // equal to it.
    let mut filler_style = ComputedStyle::new();
    filler_style.height = Length::Px(203.0);
    child
        .children
        .push(LayoutBox::new(BoxType::Block, filler_style));
    parent.children.push(child);
    parent.set_viewport(1280.0, 100.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 1280.0, 100.0),
        ..Default::default()
    };
    parent.layout(&viewport);

    assert_eq!(
        parent.children[0].dimensions.content.height, 16.0,
        "100% of the parent's 100px minus 84px, not the 203px of content"
    );
}

/// google's logo: an image first in its block with `max-height: 100%`.
/// The percentage read the parent's flow cursor (0 at the top of the
/// block), so the image came out 0x0 whatever the parent's height was.
#[test]
fn an_image_max_height_percentage_resolves_against_the_parent_not_its_cursor() {
    for (parent_height, expected) in [
        // Definite 50px parent: 100% is 50px, the ratio gives the width.
        (Length::Px(50.0), (50.0 * 272.0 / 92.0, 50.0)),
        // Auto-height parent: the percentage has no base and constrains
        // nothing, so the natural size stands.
        (Length::Auto, (272.0, 92.0)),
    ] {
        let mut parent_style = ComputedStyle::new();
        parent_style.width = Length::Px(1000.0);
        parent_style.height = parent_height.clone();
        let mut parent = LayoutBox::new(BoxType::Block, parent_style);

        let mut image_style = ComputedStyle::new();
        image_style.max_height = Length::Percent(100.0);
        parent.children.push(LayoutBox::new(
            BoxType::Image {
                url: String::new(),
                natural_width: 272.0,
                natural_height: 92.0,
            },
            image_style,
        ));
        parent.set_viewport(1280.0, 800.0);

        let viewport = Dimensions {
            content: Rect::new(0.0, 0.0, 1280.0, 800.0),
            ..Default::default()
        };
        parent.layout(&viewport);

        let image = &parent.children[0].dimensions.content;
        assert!(
            (image.width - expected.0).abs() < 0.01
                && (image.height - expected.1).abs() < 0.01,
            "parent height {parent_height:?}: image {}x{}, expected {}x{}",
            image.width,
            image.height,
            expected.0,
            expected.1
        );
    }
}

/// The percentage half and the absolute half must take the SAME base a
/// bare percentage would. Under an `auto`-height parent a bare
/// percentage is `auto` (§10.5), and so is a `calc()` carrying one —
/// which is what makes `calc()` a length rather than a second rule.
#[test]
fn a_calc_height_takes_the_same_base_a_bare_percentage_takes() {
    for (height, expected) in [
        (Length::Percent(50.0), 0.0),
        (calc_sum("calc(50% - 10px)"), 0.0),
    ] {
        let mut parent_style = ComputedStyle::new();
        parent_style.width = Length::Px(150.0);
        let mut parent = LayoutBox::new(BoxType::Block, parent_style);

        let mut child_style = ComputedStyle::new();
        child_style.height = height.clone();
        parent
            .children
            .push(LayoutBox::new(BoxType::Block, child_style));
        parent.set_viewport(900.0, 1000.0);

        let viewport = Dimensions {
            content: Rect::new(0.0, 0.0, 900.0, 1000.0),
            ..Default::default()
        };
        parent.layout(&viewport);
        assert_eq!(
            parent.children[0].dimensions.content.height, expected,
            "{height:?} must resolve against the same base as the percentage beside it"
        );
    }
}

/// A `calc()` with no percentage term is definite wherever it appears —
/// including under a parent that has no definite height to offer. Falling
/// back to the viewport there would make `calc(2em + 4px)` 1000px.
#[test]
fn a_calc_with_no_percentage_needs_no_base() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(150.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut child_style = ComputedStyle::new();
    child_style.font_size = Length::Px(20.0);
    child_style.height = calc_sum("calc(2em + 4px)");
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, child_style));
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);
    assert_eq!(parent.children[0].dimensions.content.height, 44.0);

    // …and with no viewport either. Mutation probe M11 (2026-09-21)
    // survived the case above: where the calc carries no percentage term
    // the basis cannot change the answer, so the `percent == 0` arm is
    // unobservable UNTIL the viewport fallback is also gone. This is the
    // only shape that tells `Some(0.0)` from `None` — and `None` leaves
    // the height unset, i.e. at its content.
    let mut bare_parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut bare_child = ComputedStyle::new();
    bare_child.font_size = Length::Px(20.0);
    bare_child.height = calc_sum("calc(2em + 4px)");
    bare_parent
        .children
        .push(LayoutBox::new(BoxType::Block, bare_child));
    bare_parent.set_viewport(0.0, 0.0);
    bare_parent.layout(&Dimensions::default());
    assert_eq!(
        bare_parent.children[0].dimensions.content.height, 44.0,
        "a calc with no percentage term is definite with no base at all"
    );
}

/// A calc-sized parent is a definite base for ITS percentage children —
/// the rule `a_percentage_height_chain_resolves_through_a_percentage_parent`
/// states for percentages, applied to the variant beside it.
#[test]
fn a_calc_height_parent_is_itself_a_definite_base() {
    let mut outer_style = ComputedStyle::new();
    outer_style.width = Length::Px(150.0);
    outer_style.height = Length::Px(200.0);
    let mut outer = LayoutBox::new(BoxType::Block, outer_style);

    let mut mid_style = ComputedStyle::new();
    mid_style.height = calc_sum("calc(100% - 40px)");
    let mut mid = LayoutBox::new(BoxType::Block, mid_style);

    let mut inner_style = ComputedStyle::new();
    inner_style.height = Length::Percent(50.0);
    mid.children
        .push(LayoutBox::new(BoxType::Block, inner_style));
    outer.children.push(mid);
    outer.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    outer.layout(&viewport);
    assert_eq!(outer.children[0].dimensions.content.height, 160.0);
    assert_eq!(
        outer.children[0].children[0].dimensions.content.height, 80.0,
        "50% of the calc parent's 160px, not of the viewport"
    );
}

/// `root > header(position, auto height, 16px padding) > [wrap >] bar
/// (height: <bar_height>) > 18px leaf`, laid out at 1280x800 through the
/// entry the caller picks. Returns (header content height, bar content
/// height).
fn content_sized_oof_header(
    position: Position,
    header_height: Length,
    wrapped: bool,
    bar_height: Length,
    collapse_path: bool,
) -> (f32, f32) {
    let mut leaf_style = ComputedStyle::new();
    leaf_style.height = Length::Px(18.0);
    let mut bar_style = ComputedStyle::new();
    bar_style.height = bar_height;
    let mut bar = LayoutBox::new(BoxType::Block, bar_style);
    bar.children.push(LayoutBox::new(BoxType::Block, leaf_style));

    let mut header_style = ComputedStyle::new();
    header_style.position = match position {
        Position::Fixed => rustkit_css::Position::Fixed,
        _ => rustkit_css::Position::Absolute,
    };
    header_style.top = Some(Length::Px(0.0));
    header_style.left = Some(Length::Px(0.0));
    header_style.right = Some(Length::Px(0.0));
    header_style.padding_top = Length::Px(16.0);
    header_style.padding_bottom = Length::Px(16.0);
    header_style.height = header_height;
    let mut header = LayoutBox::new(BoxType::Block, header_style);
    header.position = position;
    if wrapped {
        let mut wrap = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        wrap.children.push(bar);
        header.children.push(wrap);
    } else {
        header.children.push(bar);
    }

    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.children.push(header);
    root.set_viewport(1280.0, 800.0);
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 1280.0, 800.0),
        ..Default::default()
    };
    if collapse_path {
        let mut mc = MarginCollapseContext::new();
        let mut fc = FloatContext::new();
        root.layout_with_collapse(&cb, &mut mc, &mut fc);
    } else {
        root.layout(&cb);
    }

    let header = &root.children[0];
    let bar = if wrapped {
        &header.children[0].children[0]
    } else {
        &header.children[0]
    };
    (header.dimensions.content.height, bar.dimensions.content.height)
}

/// CSS 2.1 §10.5: a percentage height whose containing block's height
/// depends on its content computes to `auto`. github's `position: fixed`
/// header (auto height, `padding-block: 16px`) holds a `height: 100%`
/// bar; RustKit resolved that bar against the 800px viewport, so the
/// header was 832px tall and hid the page. Chrome: bar 18, header 18.
#[test]
fn a_percent_height_child_of_a_content_sized_out_of_flow_box_is_auto() {
    for collapse_path in [false, true] {
        for position in [Position::Fixed, Position::Absolute] {
            for wrapped in [false, true] {
                for bar_height in [Length::Percent(100.0), calc_sum("calc(100% - 4px)")] {
                    let (header, bar) = content_sized_oof_header(
                        position,
                        Length::Auto,
                        wrapped,
                        bar_height.clone(),
                        collapse_path,
                    );
                    assert_eq!(
                        (header, bar),
                        (18.0, 18.0),
                        "{position:?} header, wrapped={wrapped}, {bar_height:?}, \
                         collapse_path={collapse_path}: the percentage must be auto, \
                         not a share of the 800px viewport"
                    );
                }
            }
        }
    }
}

/// The guard on the rule above: a DEFINITE out-of-flow parent still
/// resolves the percentage.
#[test]
fn a_percent_height_child_of_a_definite_out_of_flow_box_still_resolves() {
    for collapse_path in [false, true] {
        let (header, bar) = content_sized_oof_header(
            Position::Fixed,
            Length::Px(50.0),
            false,
            Length::Percent(100.0),
            collapse_path,
        );
        assert_eq!((header, bar), (50.0, 50.0), "collapse_path={collapse_path}");
    }
}

/// Opposing insets make an auto-height out-of-flow box definite. Its
/// percentage-height child must therefore fill the stretched box rather
/// than take the content-sized-parent exception above.
#[test]
fn an_inset_stretched_out_of_flow_box_keeps_percentage_children_definite() {
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 1280.0, 800.0),
        ..Default::default()
    };
    for position in [Position::Fixed, Position::Absolute] {
        let mut child_style = ComputedStyle::new();
        child_style.height = Length::Percent(100.0);

        let mut overlay_style = ComputedStyle::new();
        overlay_style.height = Length::Auto;
        overlay_style.top = Some(Length::Px(0.0));
        overlay_style.bottom = Some(Length::Px(0.0));
        let mut overlay = LayoutBox::new(BoxType::Block, overlay_style);
        overlay.position = position;
        overlay.set_offsets(Some(0.0), None, Some(0.0), None);
        overlay
            .children
            .push(LayoutBox::new(BoxType::Block, child_style));

        overlay.mark_percent_height_bases(None, &containing_block);

        assert!(
            !overlay.children[0].percent_height_is_auto,
            "{position:?}: opposing insets make the parent's height definite"
        );
    }
}

/// x.com's login column: `div.min-h-[440px]` (height auto) holds a
/// `div.h-full` with 40px of content. The parent's height depends on its
/// content (min-height clamps afterwards and does not make it definite),
/// so the percentage is `auto` (CSS 2.1 §10.5). Chrome: h-full 40,
/// column 440. RustKit took the viewport fallback: 800 and 800.
#[test]
fn a_percent_height_child_of_an_in_flow_auto_height_block_is_auto() {
    for collapse_path in [false, true] {
        for height in [Length::Percent(100.0), calc_sum("calc(100% - 4px)")] {
            let mut content_style = ComputedStyle::new();
            content_style.height = Length::Px(40.0);
            let mut full_style = ComputedStyle::new();
            full_style.height = height.clone();
            let mut full = LayoutBox::new(BoxType::Block, full_style);
            full.children.push(LayoutBox::new(BoxType::Block, content_style));

            let mut column_style = ComputedStyle::new();
            column_style.min_height = Length::Px(440.0);
            let mut column = LayoutBox::new(BoxType::Block, column_style);
            column.children.push(full);

            let mut root_style = ComputedStyle::new();
            root_style.height = Length::Px(800.0);
            let mut root = LayoutBox::new(BoxType::Block, root_style);
            root.children.push(column);
            root.set_viewport(1280.0, 800.0);
            let cb = Dimensions {
                content: Rect::new(0.0, 0.0, 1280.0, 800.0),
                ..Default::default()
            };
            if collapse_path {
                let mut mc = MarginCollapseContext::new();
                let mut fc = FloatContext::new();
                root.layout_with_collapse(&cb, &mut mc, &mut fc);
            } else {
                root.layout(&cb);
            }

            let column = &root.children[0];
            assert_eq!(
                (
                    column.dimensions.content.height,
                    column.children[0].dimensions.content.height
                ),
                (440.0, 40.0),
                "{height:?}, collapse_path={collapse_path}: the percentage must be \
                 auto, not a share of the 800px viewport"
            );
        }
    }
}

/// The guard on the rule above: the root's containing block is the
/// initial containing block, so `html, body { height: 100% }` still
/// fills the viewport on the engine's entry point, which hands the root
/// a cursor-height containing block plus the ICB height as its base.
#[test]
fn html_and_body_at_100_percent_still_fill_the_viewport() {
    // The engine's root: anonymous, default style, html's height carried
    // in `root_element_height`, laid out with a cursor-height (0)
    // containing block.
    for (html_height, body_expected) in [
        (Length::Percent(100.0), 800.0),
        (Length::Px(300.0), 300.0),
        (Length::Auto, 0.0),
    ] {
        let mut body_style = ComputedStyle::new();
        body_style.height = Length::Percent(100.0);
        let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        root.root_element_height = Some(html_height.clone());
        root.children.push(LayoutBox::new(BoxType::Block, body_style));
        root.set_viewport(1280.0, 800.0);
        let cb = Dimensions {
            content: Rect::new(0.0, 0.0, 1280.0, 0.0),
            ..Default::default()
        };
        let mut mc = MarginCollapseContext::new();
        mc.children_are_formatting_roots = true;
        let mut fc = FloatContext::new();
        root.layout_with_collapse(&cb, &mut mc, &mut fc);
        assert_eq!(
            root.children[0].dimensions.content.height, body_expected,
            "html {{ height: {html_height:?} }}"
        );
    }
}

/// The abspos twin of `a_calc_height_resolves_against_its_parents_definite_height`.
/// During flow layout an out-of-flow child is handed a stand-in whose
/// `content.height` is the parent's flow cursor, so a percentage (or a
/// calc carrying one) resolves against "content laid out so far" —
/// chrome_rustkit's `.sidebar` read 84 and came out zero tall. Both
/// heights are asserted in one test because the rule is one rule: a calc
/// must take the same base the bare percentage beside it takes.
#[test]
fn an_out_of_flow_percentage_height_resolves_against_its_containing_block() {
    for (height, expected) in [
        (Length::Percent(100.0), 100.0),
        (calc_sum("calc(100% - 84px)"), 16.0),
    ] {
        let mut parent_style = ComputedStyle::new();
        parent_style.width = Length::Px(1280.0);
        parent_style.height = Length::Px(100.0);
        let mut parent = LayoutBox::new(BoxType::Block, parent_style);

        // Two in-flow siblings ahead of it, so the flow cursor (84) is a
        // different number from the containing block's height (100) and
        // the test can tell which one was used.
        for h in [40.0_f32, 44.0] {
            let mut sib = ComputedStyle::new();
            sib.height = Length::Px(h);
            parent.children.push(LayoutBox::new(BoxType::Block, sib));
        }

        let mut sidebar_style = ComputedStyle::new();
        sidebar_style.position = rustkit_css::Position::Absolute;
        sidebar_style.top = Some(Length::Px(84.0));
        sidebar_style.left = Some(Length::Px(0.0));
        sidebar_style.width = Length::Px(220.0);
        sidebar_style.height = height.clone();
        let mut sidebar = LayoutBox::new(BoxType::Block, sidebar_style);
        sidebar.position = Position::Absolute;
        parent.children.push(sidebar);
        parent.set_viewport(1280.0, 100.0);

        let viewport = Dimensions {
            content: Rect::new(0.0, 0.0, 1280.0, 100.0),
            ..Default::default()
        };
        parent.layout(&viewport);

        assert_eq!(
            parent.children[2].dimensions.content.height, expected,
            "{height:?} must resolve against the containing block's 100px, \
             not the 84px flow cursor"
        );
    }
}

/// `min-height` and `max-height` read a calc through the same basis their
/// `Percent` arm uses. Without their own arms a calc min-height is 0 and a
/// calc max-height is infinite — both silently absent rather than wrong,
/// which is the harder kind to notice.
#[test]
fn a_calc_min_and_max_height_clamp_like_the_percentage_beside_them() {
    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };

    let mut floored_style = ComputedStyle::new();
    floored_style.width = Length::Px(150.0);
    floored_style.height = Length::Px(10.0);
    floored_style.min_height = calc_sum("calc(50% - 100px)");
    let mut floored = LayoutBox::new(BoxType::Block, floored_style);
    floored.set_viewport(900.0, 1000.0);
    floored.layout(&viewport);
    assert_eq!(
        floored.dimensions.content.height, 400.0,
        "50% of the 1000px viewport minus 100px, the basis the Percent arm uses"
    );

    let mut capped_style = ComputedStyle::new();
    capped_style.width = Length::Px(150.0);
    capped_style.height = Length::Px(900.0);
    capped_style.max_height = calc_sum("calc(50% - 100px)");
    let mut capped = LayoutBox::new(BoxType::Block, capped_style);
    capped.set_viewport(900.0, 1000.0);
    capped.layout(&viewport);
    assert_eq!(capped.dimensions.content.height, 400.0);
}

/// A calc width needs no arm of its own — `calculate_block_width` already
/// funnels every non-`auto` width through `length_to_px`. Asserted rather
/// than assumed, because "it already works" is the claim most likely to
/// stop being true silently.
#[test]
fn a_calc_width_resolves_through_the_existing_width_path() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(400.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut child_style = ComputedStyle::new();
    child_style.width = calc_sum("calc(100% - 40px)");
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, child_style));
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);
    assert_eq!(parent.children[0].dimensions.content.width, 360.0);
}

/// A border-box parent whose padding exceeds its specified height has a
/// content box of zero, never a negative one — and the base it hands a
/// percentage child is that clamped value. Without the floor the child
/// comes out NEGATIVE, which no other guard here can reach.
#[test]
fn a_percentage_child_of_an_over_padded_border_box_parent_is_never_negative() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(150.0);
    parent_style.height = Length::Px(10.0);
    parent_style.box_sizing = BoxSizing::BorderBox;
    parent_style.padding_top = Length::Px(20.0);
    parent_style.padding_bottom = Length::Px(20.0);
    let mut parent = LayoutBox::new(BoxType::Block, parent_style);

    let mut child_style = ComputedStyle::new();
    child_style.height = Length::Percent(100.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, child_style));
    parent.set_viewport(900.0, 1000.0);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 1000.0),
        ..Default::default()
    };
    parent.layout(&viewport);
    assert_eq!(parent.children[0].dimensions.content.height, 0.0);
}

/// The root case the public `f32` entry still has to get right: a
/// containing block with NO height at all (the shape
/// `layout(&Dimensions::default())` hands the root) is "no definite base",
/// not a definite zero, so the viewport fallback stands. Converting it to
/// `Some(0.0)` at that boundary would size every percentage-height root
/// box to zero.
#[test]
fn a_zero_height_containing_block_is_absent_not_a_definite_zero() {
    let mut root_style = ComputedStyle::new();
    root_style.width = Length::Px(150.0);
    root_style.height = Length::Percent(100.0);
    let mut root = LayoutBox::new(BoxType::Block, root_style);
    root.set_viewport(900.0, 1000.0);

    let containing = Dimensions {
        content: Rect::new(0.0, 0.0, 900.0, 0.0),
        ..Default::default()
    };
    root.layout(&containing);
    assert_eq!(
        root.dimensions.content.height, 1000.0,
        "no containing-block height means the viewport fallback, not 0"
    );
}

/// WPT overflow-wrap-anywhere-001: `::after { position:absolute; inset:0 }`
/// on a `height: 100px` div holding 54px of flow content was 54px tall —
/// the abspos child resolved `bottom` against the parent's flow cursor
/// (the static-position stand-in), not the parent's definite height.
/// T-RED without `reanchor_absolute`: height reads 54, not 100.
#[test]
fn abspos_inset_fills_parents_definite_height_not_its_flow_cursor() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(100.0);
    parent_style.height = Length::Px(100.0);
    let mut parent = LayoutBox::with_position(BoxType::Block, parent_style, Position::Relative);

    let mut flow_style = ComputedStyle::new();
    flow_style.height = Length::Px(54.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, flow_style));

    let mut cover =
        LayoutBox::with_position(BoxType::Block, ComputedStyle::new(), Position::Absolute);
    cover.set_offsets(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    parent.children.push(cover);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    parent.layout(&viewport);

    let cover = &parent.children[1];
    assert_eq!(
        cover.dimensions.content.height, 100.0,
        "inset:0 must stretch to the containing block's definite height"
    );
    assert_eq!(cover.dimensions.content.y, parent.dimensions.content.y);
    assert_eq!(cover.dimensions.content.width, 100.0);
}

/// An auto-height parent anchors its abspos child to its FINAL content
/// height (30px of flow here) — the same answer the flow cursor gave
/// when the child came last, now guaranteed regardless of order.
/// image-gallery's `.aspect-box > .content`, driven through the REAL
/// entry point rather than through `layout_flex_container` directly.
///
/// This guard exists because the flex-side guards cannot see the caller.
/// They call `layout_flex_container_in` and pass the containing block
/// themselves, so they hold the rule but not the wiring: a `lib.rs` call
/// site that hands over `None` puts every item back at the top edge and
/// leaves all six of them green. `LayoutBox::layout` is what grid Phase 9
/// uses for an out-of-flow grandchild, so this is the path the page takes.
///
/// 100px card, `inset: 0` column flex container, `justify-content: center`,
/// two items summing 50: the free space is 50 and the stack starts at 25.
/// Justifying in the 50px flow cursor instead starts it at 0.
#[test]
fn an_inset_overlays_flex_line_centres_in_the_card_through_the_layout_entry_point() {
    let mut card_style = ComputedStyle::new();
    card_style.width = Length::Px(100.0);
    card_style.height = Length::Px(100.0);
    let mut card = LayoutBox::with_position(BoxType::Block, card_style, Position::Relative);

    let mut overlay_style = ComputedStyle::new();
    overlay_style.display = rustkit_css::Display::Flex;
    overlay_style.flex_direction = rustkit_css::FlexDirection::Column;
    overlay_style.justify_content = rustkit_css::JustifyContent::Center;
    let mut overlay =
        LayoutBox::with_position(BoxType::Block, overlay_style, Position::Absolute);
    overlay.set_offsets(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    for h in [30.0, 20.0] {
        let mut item_style = ComputedStyle::new();
        item_style.height = Length::Px(h);
        overlay
            .children
            .push(LayoutBox::new(BoxType::Block, item_style));
    }
    card.children.push(overlay);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    card.layout(&viewport);

    let overlay = &card.children[0];
    assert_eq!(
        overlay.dimensions.content.height, 100.0,
        "the overlay itself must stretch to the card (the precondition)"
    );
    let lead = overlay.children[0].dimensions.content.y - overlay.dimensions.content.y;
    assert!(
        (lead - 25.0).abs() < 0.01,
        "50 of content centred in the card's 100 leaves 25 above, not {lead} \
         — the flex line was justified in the flow cursor"
    );
}

/// The re-anchor must not resize or re-justify a box that is NOT
/// inset-definite. `top: 0` alone leaves the height indefinite (CSS2
/// §10.6.4 needs both offsets), so such a flex container stays sized by
/// its content and its line keeps the packing it already had — the
/// re-justify has to be gated on the rule, not on being a flex container
/// that happens to be out of flow.
#[test]
fn the_reanchor_leaves_a_flex_container_with_only_one_inset_alone() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(100.0);
    parent_style.height = Length::Px(200.0);
    let mut parent = LayoutBox::with_position(BoxType::Block, parent_style, Position::Relative);

    let mut overlay_style = ComputedStyle::new();
    overlay_style.display = rustkit_css::Display::Flex;
    overlay_style.flex_direction = rustkit_css::FlexDirection::Column;
    overlay_style.justify_content = rustkit_css::JustifyContent::Center;
    let mut overlay =
        LayoutBox::with_position(BoxType::Block, overlay_style, Position::Absolute);
    overlay.set_offsets(Some(0.0), None, None, None);
    for h in [30.0, 20.0] {
        let mut item_style = ComputedStyle::new();
        item_style.height = Length::Px(h);
        overlay
            .children
            .push(LayoutBox::new(BoxType::Block, item_style));
    }
    parent.children.push(overlay);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    parent.layout(&viewport);

    let overlay = &parent.children[0];
    assert_eq!(
        overlay.dimensions.content.height, 50.0,
        "one inset is not a definite height: the container is its content's 50"
    );
    let lead = overlay.children[0].dimensions.content.y - overlay.dimensions.content.y;
    assert!(
        lead.abs() < 0.01,
        "no free space in a content-sized container: expected 0, got {lead}"
    );
}

/// The re-anchor must not touch `position: fixed` (viewport containing
/// block) or a parent whose height is auto (nothing definite to anchor
/// to — the flow-cursor stand-in stays the best available answer).
#[test]
fn abspos_reanchor_uses_auto_height_parents_final_height() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(100.0);
    let mut parent = LayoutBox::with_position(BoxType::Block, parent_style, Position::Relative);
    let mut flow_style = ComputedStyle::new();
    flow_style.height = Length::Px(30.0);
    parent
        .children
        .push(LayoutBox::new(BoxType::Block, flow_style));
    let mut cover =
        LayoutBox::with_position(BoxType::Block, ComputedStyle::new(), Position::Absolute);
    cover.set_offsets(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    parent.children.push(cover);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    parent.layout(&viewport);
    assert_eq!(parent.children[1].dimensions.content.height, 30.0);
}

/// n46 (settings' toggle knobs 21px above their sliders): a `bottom: 2px`
/// knob inside an `inset: 0` slider inside a 26px-tall positioned box.
/// The slider's height comes from its inset stretch, which resolved
/// AFTER its children laid out — so the knob's `bottom` was measured
/// against a 0px-tall stand-in and sat against the slider's top. T-RED
/// without the post-layout re-anchor: knob y = slider.y - 22.
#[test]
fn abspos_bottom_inside_inset_stretched_parent_anchors_to_stretched_height() {
    let mut toggle_style = ComputedStyle::new();
    toggle_style.width = Length::Px(48.0);
    toggle_style.height = Length::Px(26.0);
    let mut toggle = LayoutBox::with_position(BoxType::Block, toggle_style, Position::Relative);

    let mut slider_style = ComputedStyle::new();
    slider_style.border_top_width = Length::Px(1.0);
    slider_style.border_bottom_width = Length::Px(1.0);
    slider_style.border_left_width = Length::Px(1.0);
    slider_style.border_right_width = Length::Px(1.0);
    let mut slider = LayoutBox::with_position(BoxType::Block, slider_style, Position::Absolute);
    slider.set_offsets(Some(0.0), Some(0.0), Some(0.0), Some(0.0));

    let mut knob_style = ComputedStyle::new();
    knob_style.width = Length::Px(20.0);
    knob_style.height = Length::Px(20.0);
    let mut knob = LayoutBox::with_position(BoxType::Block, knob_style, Position::Absolute);
    knob.set_offsets(None, None, Some(2.0), Some(2.0));
    slider.children.push(knob);
    toggle.children.push(slider);

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    toggle.layout(&viewport);

    // A bare root lays out at the stand-in's cursor (viewport bottom);
    // everything below is relative to the toggle's border box.
    let (tx, ty) = (
        toggle.dimensions.border_box().x,
        toggle.dimensions.border_box().y,
    );
    let slider = &toggle.children[0];
    assert_eq!(slider.dimensions.border_box().height, 26.0, "inset:0 fills the toggle");
    let knob = &slider.children[0];
    // Chrome 148: padding box of the slider is y 1..25; knob = 25 - 2 - 20 = 3.
    assert_eq!(
        knob.dimensions.content.y - ty,
        3.0,
        "knob sits 2px above the slider's padding-box bottom"
    );
    assert_eq!(knob.dimensions.content.x - tx, 3.0);
}

/// CSS 2.1 §10.1: the containing block is the positioned ancestor's
/// PADDING box. A `bottom: 4px` knob in an auto-height parent with
/// `padding: 8px 0` holding 48px of flow lands at 8 + 48 + 8 - 4 - 20,
/// not 8 + 48 - 24 (content box).
#[test]
fn abspos_bottom_resolves_against_padding_box_of_auto_height_parent() {
    let mut parent_style = ComputedStyle::new();
    parent_style.width = Length::Px(380.0);
    parent_style.padding_top = Length::Px(8.0);
    parent_style.padding_bottom = Length::Px(8.0);
    let mut parent = LayoutBox::with_position(BoxType::Block, parent_style, Position::Relative);

    let mut knob_style = ComputedStyle::new();
    knob_style.width = Length::Px(20.0);
    knob_style.height = Length::Px(20.0);
    let mut knob = LayoutBox::with_position(BoxType::Block, knob_style, Position::Absolute);
    knob.set_offsets(None, Some(4.0), Some(4.0), None);
    // The knob comes FIRST so the flow cursor is 0 when it lays out.
    parent.children.push(knob);
    for _ in 0..2 {
        let mut line = ComputedStyle::new();
        line.height = Length::Px(24.0);
        parent.children.push(LayoutBox::new(BoxType::Block, line));
    }

    let viewport = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    parent.layout(&viewport);

    let pb = parent.dimensions.border_box();
    assert_eq!(pb.height, 64.0);
    let knob = &parent.children[0];
    assert_eq!(
        knob.dimensions.content.y - pb.y,
        64.0 - 4.0 - 20.0,
        "bottom: against the padding box"
    );
    assert_eq!(
        knob.dimensions.content.x - pb.x,
        380.0 - 4.0 - 20.0,
        "right: against the padding box"
    );
}

#[test]
fn test_z_index_stacking() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::with_position(BoxType::Block, style, Position::Absolute);
    layout_box.set_z_index(5);

    assert_eq!(layout_box.z_index, 5);
    let ctx = layout_box.stacking_context.as_ref().unwrap();
    assert!(ctx.creates_context);
    assert_eq!(ctx.z_index, 5);
}

#[test]
fn test_display_list_build() {
    let mut style = ComputedStyle::new();
    style.background_color = Color::from_rgb(255, 255, 255);

    let mut layout_box = LayoutBox::new(BoxType::Block, style);
    // Set dimensions - render_background skips zero-sized boxes
    layout_box.dimensions.content = Rect::new(0.0, 0.0, 100.0, 100.0);
    let display_list = DisplayList::build(&layout_box);

    assert!(!display_list.commands.is_empty());
}

#[test]
fn inline_wrappers_keep_text_clips_and_lifted_children_in_paint_order() {
    let make = |kind| {
        let mut b = LayoutBox::new(kind, ComputedStyle::new());
        b.dimensions.content = Rect::new(0.0, 0.0, 90.0, 20.0);
        b
    };
    let inline = || {
        let mut b = make(BoxType::Inline);
        b.style.display = rustkit_css::Display::Inline;
        b
    };
    let mut nested = inline();
    nested.style.background_color = Color::from_rgb(20, 30, 40);
    nested.dimensions.border.bottom = 1.0;
    nested.children.push(make(BoxType::Text("nested".into())));
    let mut lifted = make(BoxType::Block);
    lifted.position = Position::Absolute;
    lifted.set_z_index(2);
    lifted.style.background_color = Color::from_rgb(0, 0, 255);
    nested.children.push(lifted);
    let mut clipped = inline();
    clipped.style.overflow_x = rustkit_css::Overflow::Hidden;
    clipped.children.push(make(BoxType::Text("clipped".into())));
    let mut wrapper = inline();
    wrapper.children.extend([nested, clipped]);
    let mut block = make(BoxType::Block);
    block.children.push(wrapper);
    let mut root = make(BoxType::Block);
    root.children.push(block);

    let commands = DisplayList::build(&root).commands;
    assert_eq!(commands.iter().filter(|c| matches!(c, DisplayCommand::Text { .. })).count(), 2);
    assert!(commands.iter().any(|c| matches!(c, DisplayCommand::PushClip(_))));
    assert_eq!(commands.iter().filter(|c| matches!(c, DisplayCommand::PushStackingContext { .. })).count(), 1);
    // An inactive stacking record forces the ordinary wrapper path
    // without changing its paint or creating a stacking context.
    let wrapper = &mut root.children[0].children[0];
    wrapper.stacking_context = Some(StackingContext::default());
    wrapper.children[0].stacking_context = Some(StackingContext::default());
    assert_eq!(commands, DisplayList::build(&root).commands);
}

#[test]
fn text_run_paints_no_background_of_its_own() {
    // The engine copies box decorations onto text children (the gradient
    // for gradient text; a pseudo-element's whole style). Only the
    // element paints them.
    let mut text_style = ComputedStyle::new();
    text_style.background_color = Color::from_rgb(255, 0, 0);
    let mut text = LayoutBox::new(BoxType::Text("🌆".to_string()), text_style);
    text.dimensions.content = Rect::new(10.0, 10.0, 48.0, 63.0);
    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    parent.dimensions.content = Rect::new(0.0, 0.0, 200.0, 100.0);
    parent.children.push(text);
    let display_list = DisplayList::build(&parent);
    let fills: Vec<String> = display_list
        .commands
        .iter()
        .map(|c| format!("{:?}", c))
        .filter(|c| c.starts_with("SolidColor") || c.starts_with("RoundedRect"))
        .collect();
    assert!(fills.is_empty(), "text run painted a box fill: {:?}", fills);
}

#[test]
fn test_display_list_with_positioned() {
    let style = ComputedStyle::new();
    let mut parent = LayoutBox::new(BoxType::Block, style.clone());

    let mut child = LayoutBox::with_position(BoxType::Block, style, Position::Absolute);
    child.set_z_index(-1);
    parent.children.push(child);

    let display_list = DisplayList::build(&parent);

    // Should have commands for both parent and child
    assert!(!display_list.commands.is_empty());
}

#[test]
fn test_paint_order() {
    let style = ComputedStyle::new();
    let mut parent = LayoutBox::new(BoxType::Block, style.clone());

    // Add normal flow child
    let normal = LayoutBox::new(BoxType::Block, style.clone());
    parent.children.push(normal);

    // Add positioned child with positive z-index
    let mut positive_z =
        LayoutBox::with_position(BoxType::Block, style.clone(), Position::Absolute);
    positive_z.set_z_index(1);
    parent.children.push(positive_z);

    // Add positioned child with negative z-index
    let mut negative_z = LayoutBox::with_position(BoxType::Block, style, Position::Absolute);
    negative_z.set_z_index(-1);
    parent.children.push(negative_z);

    let paint_order = parent.get_paint_order();

    // Order should be: negative z-index, normal flow, positive z-index
    assert_eq!(paint_order.len(), 3);
    assert_eq!(paint_order[0].z_index, -1);
    assert_eq!(paint_order[1].position, Position::Static);
    assert_eq!(paint_order[2].z_index, 1);
}

#[test]
fn test_sticky_positioning_state_initialization() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::with_position(BoxType::Block, style, Position::Sticky);

    // Set position offsets (sticky threshold)
    layout_box.set_offsets(Some(10.0), None, None, None);

    // Set dimensions as if layout happened
    layout_box.dimensions.content.x = 0.0;
    layout_box.dimensions.content.y = 100.0;
    layout_box.dimensions.content.width = 200.0;
    layout_box.dimensions.content.height = 50.0;

    // Create containing block
    let containing_block = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };

    // Apply position offsets - this should initialize sticky_state
    layout_box.apply_position_offsets(&containing_block);

    // Verify sticky_state was created
    assert!(layout_box.sticky_state.is_some());

    let sticky = layout_box.sticky_state.as_ref().unwrap();
    assert!(!sticky.is_stuck);
    assert!(sticky.offsets.top.is_some());
    assert_eq!(sticky.offsets.top.unwrap(), 10.0);
}

#[test]
fn test_sticky_update_not_stuck() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::with_position(BoxType::Block, style, Position::Sticky);

    layout_box.set_offsets(Some(10.0), None, None, None);

    // Element at y=100
    layout_box.dimensions.content.y = 100.0;
    layout_box.dimensions.content.height = 50.0;
    layout_box.dimensions.content.width = 200.0;

    let containing_block = Dimensions::default();
    layout_box.apply_position_offsets(&containing_block);

    let container = Rect::new(0.0, 0.0, 800.0, 600.0);

    // Scroll position is 0 - element should not be stuck
    // Threshold is original_y - top_offset = 100 - 10 = 90
    layout_box.update_sticky_positions(0.0, 0.0, container);

    let sticky = layout_box.sticky_state.as_ref().unwrap();
    assert!(!sticky.is_stuck);
}

#[test]
fn test_sticky_update_stuck() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::with_position(BoxType::Block, style, Position::Sticky);

    layout_box.set_offsets(Some(10.0), None, None, None);

    // Element at y=100
    layout_box.dimensions.content.y = 100.0;
    layout_box.dimensions.content.height = 50.0;
    layout_box.dimensions.content.width = 200.0;

    let containing_block = Dimensions::default();
    layout_box.apply_position_offsets(&containing_block);

    let container = Rect::new(0.0, 0.0, 800.0, 600.0);

    // Scroll position is 150 - element should be stuck
    // Threshold is original_y - top_offset = 100 - 10 = 90
    // scroll_y (150) > threshold (90), so should stick
    layout_box.update_sticky_positions(0.0, 150.0, container);

    let sticky = layout_box.sticky_state.as_ref().unwrap();
    assert!(sticky.is_stuck);
}

#[test]
fn test_sticky_reset() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::with_position(BoxType::Block, style, Position::Sticky);

    layout_box.set_offsets(Some(10.0), None, None, None);

    layout_box.dimensions.content.y = 100.0;
    layout_box.dimensions.content.height = 50.0;
    layout_box.dimensions.content.width = 200.0;

    let containing_block = Dimensions::default();
    layout_box.apply_position_offsets(&containing_block);

    let container = Rect::new(0.0, 0.0, 800.0, 600.0);

    // First, make it stuck
    layout_box.update_sticky_positions(0.0, 150.0, container);
    assert!(layout_box.sticky_state.as_ref().unwrap().is_stuck);

    // Reset
    layout_box.reset_sticky_positions();
    assert!(!layout_box.sticky_state.as_ref().unwrap().is_stuck);
}

#[test]
fn test_display_list_build_with_scroll() {
    let style = ComputedStyle::new();
    let mut layout_box = LayoutBox::new(BoxType::Block, style.clone());
    layout_box.dimensions.content = Rect::new(0.0, 0.0, 800.0, 600.0);

    // Add a sticky child
    let mut sticky_child = LayoutBox::with_position(BoxType::Block, style, Position::Sticky);
    sticky_child.set_offsets(Some(10.0), None, None, None);
    sticky_child.dimensions.content = Rect::new(0.0, 100.0, 200.0, 50.0);

    let containing_block = Dimensions::default();
    sticky_child.apply_position_offsets(&containing_block);

    layout_box.children.push(sticky_child);

    let viewport = Rect::new(0.0, 0.0, 800.0, 600.0);

    // Build with scroll = 0 (not stuck)
    let _display_list = DisplayList::build_with_scroll(&mut layout_box, 0.0, 0.0, viewport);

    // Verify sticky child is not stuck
    let sticky = layout_box.children[0].sticky_state.as_ref().unwrap();
    assert!(!sticky.is_stuck);

    // Build with scroll = 150 (should be stuck)
    let _display_list = DisplayList::build_with_scroll(&mut layout_box, 0.0, 150.0, viewport);

    // Verify sticky child is now stuck
    let sticky = layout_box.children[0].sticky_state.as_ref().unwrap();
    assert!(sticky.is_stuck);
}
