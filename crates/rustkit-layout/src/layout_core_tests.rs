use super::*;
use crate::inline_float_tests::containing_1000;

#[test]
fn test_text_align_left_is_noop_for_inline_box() {
    // Default (left) alignment must leave an inline box at the origin.
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 200.0, 0.0);
    let block_style = ComputedStyle::new(); // text_align defaults to Left
    let mut span_style = ComputedStyle::new();
    span_style.width = Length::Px(50.0);
    let mut block = LayoutBox::new(BoxType::Block, block_style);
    block
        .children
        .push(LayoutBox::new(BoxType::Inline, span_style));
    block.layout(&cb);
    assert_eq!(block.children[0].dimensions.content.x, 0.0);
}

#[test]
fn test_auto_margins_ignored_on_floats() {
    // Floated boxes use auto margins as 0 (CSS 2.1 §10.3.5)
    let mut style = ComputedStyle::new();
    style.width = Length::Px(600.0);
    style.margin_left = Length::Auto;
    style.margin_right = Length::Auto;
    let mut layout_box = LayoutBox::with_float(BoxType::Block, style, Float::Left);
    layout_box.calculate_block_width(&containing_1000());
    assert_eq!(layout_box.dimensions.margin.left, 0.0);
    assert_eq!(layout_box.dimensions.margin.right, 0.0);
}

// ---- CSS 2.1 §10.3.7: out-of-flow `width: auto` is shrink-to-fit ----
//
// Driven through `calculate_block_width`, the function the engine calls,
// rather than through the free helpers alone: `.footer { position: fixed;
// bottom: 1rem }` on new_tab was 1280px wide against Chrome's 137.59
// because the WIRING sent every auto width down §10.3.3's fill path, and
// a helper that computes the right number but is never reached is worth
// nothing. Every expected width below is derived from the shaper the
// engine uses, never a hardcoded pixel count, so these do not encode this
// seat's stub font metrics as if they were Chrome's.

/// The text this measures must contain a space, so min-content (longest
/// word) and max-content (whole run) are genuinely different numbers and
/// a test can tell which one a formula returned.
const STF_TEXT: &str = "aaaaaaaaaaaaaaaaaaaa bb";

fn stf_measure(s: &str) -> f32 {
    let st = ComputedStyle::new();
    let fs = match st.font_size {
        Length::Px(px) => px,
        _ => 16.0,
    };
    measure_text_advanced(s, &st.font_family, fs, st.font_weight, st.font_style).width
}

/// An out-of-flow box carrying one text child, laid out against `cb_width`.
fn stf_box(position: Position, left: Option<f32>, right: Option<f32>) -> LayoutBox {
    let mut b = LayoutBox::with_position(BoxType::Block, ComputedStyle::new(), position);
    b.set_offsets(None, right, None, left);
    b.children.push(LayoutBox::new(
        BoxType::Text(STF_TEXT.to_string()),
        ComputedStyle::new(),
    ));
    b
}

fn stf_width(mut b: LayoutBox, cb_width: f32) -> f32 {
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, cb_width, 600.0);
    b.calculate_block_width(&cb);
    b.dimensions.content.width
}

#[test]
fn an_inset_stretch_never_overrides_a_specified_height() {
    // CSS2 §10.6.4 stretches an out-of-flow box between `top` and
    // `bottom` only where `height` is auto; with a height specified the
    // constraint is over-determined and `bottom` is the one that gives.
    // `inset_definite_content_height` is the single copy of that rule
    // and BOTH its callers depend on the check: the positioning path
    // would otherwise resize a 40px overlay to its containing block.
    let mut style = ComputedStyle::new();
    style.height = Length::Px(40.0);
    let mut b = LayoutBox::with_position(BoxType::Block, style, Position::Absolute);
    b.set_offsets(Some(0.0), None, Some(0.0), None);
    b.dimensions.content.height = 40.0;
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 300.0, 200.0),
        ..Default::default()
    };
    b.apply_position_offsets(&cb);
    assert_eq!(
        b.dimensions.content.height, 40.0,
        "a specified height survives inset: 0"
    );
}

#[test]
fn an_out_of_flow_auto_width_box_shrinks_to_its_content() {
    // Room to spare: shrink-to-fit is the max-content width, NOT the
    // containing block. This is new_tab's footer defect in miniature.
    let max_content = stf_measure(STF_TEXT);
    for position in [Position::Fixed, Position::Absolute] {
        let w = stf_width(stf_box(position, None, None), 1000.0);
        assert!(
            (w - max_content).abs() < 0.01,
            "{position:?} with width:auto must shrink to its max-content \
             width {max_content}, got {w}"
        );
        assert!(w < 1000.0, "{position:?} must not fill the containing block");
    }
}

#[test]
fn an_in_flow_auto_width_block_still_fills_its_containing_block() {
    // §10.3.3 is a different rule wearing the same keyword and must not
    // have been dragged along.
    assert_eq!(stf_width(stf_box(Position::Static, None, None), 1000.0), 1000.0);
    assert_eq!(
        stf_width(stf_box(Position::Relative, None, None), 1000.0),
        1000.0
    );
}

#[test]
fn an_out_of_flow_box_with_both_inline_offsets_still_stretches() {
    // `inset: 0` overlays (settings' toggle sliders) solve for width and
    // fill between left and right. Shrinking them would be a regression
    // dressed as a fix.
    let w = stf_width(stf_box(Position::Absolute, Some(0.0), Some(0.0)), 1000.0);
    assert_eq!(w, 1000.0, "left+right both set must keep the stretch");
}

#[test]
fn one_inline_offset_alone_does_not_restore_the_stretch() {
    // §10.3.7 stretches only when BOTH are given; with exactly one, width
    // is shrink-to-fit and the other offset is solved afterwards.
    let max_content = stf_measure(STF_TEXT);
    for (l, r) in [(Some(10.0), None), (None, Some(10.0))] {
        let w = stf_width(stf_box(Position::Absolute, l, r), 1000.0);
        assert!(
            (w - max_content).abs() < 0.01,
            "left={l:?} right={r:?} must still shrink to fit, got {w}"
        );
    }
}

#[test]
fn shrink_to_fit_is_clamped_by_the_available_width() {
    // min(max(min-content, available), max-content): with available
    // BETWEEN the two intrinsic sizes, available wins.
    let min_content = stf_measure("aaaaaaaaaaaaaaaaaaaa");
    let max_content = stf_measure(STF_TEXT);
    let available = (min_content + max_content) / 2.0;
    assert!(min_content < available && available < max_content, "fixture setup");
    let w = stf_width(stf_box(Position::Fixed, None, None), available);
    assert!(
        (w - available).abs() < 0.01,
        "available {available} must clamp the preferred width, got {w}"
    );
}

#[test]
fn shrink_to_fit_is_floored_by_the_min_content_width() {
    // Available narrower than the longest unbreakable word: the floor
    // wins and the box overflows, rather than being squeezed to fit.
    let min_content = stf_measure("aaaaaaaaaaaaaaaaaaaa");
    let available = min_content / 4.0;
    let w = stf_width(stf_box(Position::Fixed, None, None), available);
    assert!(
        (w - min_content).abs() < 0.01,
        "min-content {min_content} is the floor, got {w} (available {available})"
    );
}

#[test]
fn shrink_to_fit_measures_content_not_the_padding_box() {
    // The intrinsic estimators answer BORDER-box widths; the used value
    // here is a CONTENT width. Subtracting the wrong amount, or none,
    // moves the box by exactly its horizontal padding+border.
    let max_content = stf_measure(STF_TEXT);
    let mut b = stf_box(Position::Fixed, None, None);
    b.style.padding_left = Length::Px(10.0);
    b.style.padding_right = Length::Px(10.0);
    b.style.border_left_width = Length::Px(2.0);
    b.style.border_right_width = Length::Px(2.0);
    let w = stf_width(b, 1000.0);
    assert!(
        (w - max_content).abs() < 0.01,
        "content width must be the content's own max-content {max_content}, got {w}"
    );
}

#[test]
fn the_out_of_flow_contribution_rule_does_not_size_the_box_itself() {
    // The split this rule needed: the estimators answer 0 for an
    // out-of-flow box because it contributes nothing to an ANCESTOR, and
    // sizing it from that would give a zero-width footer.
    let b = stf_box(Position::Fixed, None, None);
    assert_eq!(crate::grid::estimate_max_content_width(&b), 0.0);
    assert_eq!(crate::grid::estimate_min_content_width(&b), 0.0);
    assert!(crate::grid::own_max_content_width(&b) > 0.0);
    assert!(crate::grid::own_min_content_width(&b) > 0.0);
    // …and an out-of-flow CHILD still contributes nothing to its parent.
    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    parent.children.push(stf_box(Position::Absolute, None, None));
    assert_eq!(crate::grid::own_max_content_width(&parent), 0.0);
}

// ---- a form control's intrinsic contribution (n67) -------------------
//
// `settings`' footer is `display: flex; justify-content: space-between`
// with a `.btn-group { display: flex; gap: 8px }` as its second item, so
// the group's width IS its max-content contribution. Its two buttons
// carried none of their labels into that figure: the group measured 68
// (34 + 34, the author padding+border of each) against Chrome's 194.70,
// and flex-shrink then squeezed the buttons themselves to 38.57 and 34.00
// against 117.92 and 68.78.

fn n67_button(label: &str) -> LayoutBox {
    // Mirrors `settings`' `.btn`: 0.6rem 1rem padding and a 1px border, so
    // the author padding+border (34px) is large enough that a contribution
    // built from it ALONE still looks like a plausible width. A bare
    // control would not tell the two apart.
    let mut s = ComputedStyle::new();
    s.box_sizing = BoxSizing::BorderBox;
    s.font_size = Length::Px(13.6);
    s.padding_left = Length::Px(16.0);
    s.padding_right = Length::Px(16.0);
    s.border_left_width = Length::Px(1.0);
    s.border_right_width = Length::Px(1.0);
    LayoutBox::new(
        BoxType::FormControl(FormControlType::Button {
            label: label.to_string(),
            button_type: "button".to_string(),
        }),
        s,
    )
}

#[test]
fn a_form_controls_max_content_contribution_carries_its_label() {
    let b = n67_button("Save Settings");
    let intrinsic = match &b.box_type {
        BoxType::FormControl(c) => crate::form_control_intrinsic_size(&b.style, c).0,
        _ => unreachable!(),
    };
    let padding_border = crate::grid::horizontal_padding_border(&b.style);
    // The label is what the generic child walk could not see, so assert on
    // it directly: a contribution equal to the padding box alone is the
    // defect, and one equal to padding box PLUS the intrinsic is the
    // double-count (the intrinsic is already a border-box figure).
    assert!(
        intrinsic > padding_border + 1.0,
        "fixture: the label must be worth measuring ({intrinsic} vs {padding_border})"
    );
    let got = crate::grid::own_max_content_width(&b);
    assert!(
        (got - intrinsic).abs() < 0.01,
        "a button contributes its intrinsic border-box width {intrinsic}, got {got} \
         (padding+border alone is {padding_border}, \
         padding+border plus the intrinsic is {})",
        padding_border + intrinsic
    );
}

#[test]
fn an_explicit_pixel_width_wins_over_a_form_controls_label() {
    // The label must not override a specified width — the arm sits BELOW
    // the `width: Px` check, and moving it above would silently re-size
    // every explicitly sized control from its text.
    let mut b = n67_button("Save Settings");
    b.style.width = Length::Px(40.0);
    let got = crate::grid::own_max_content_width(&b);
    assert!(
        (got - 40.0).abs() < 0.01,
        "a specified border-box width is the contribution, got {got}"
    );
}

#[test]
fn a_flex_container_of_buttons_measures_the_buttons_and_the_gap() {
    // The settings-footer shape: the contribution of the GROUP is what
    // sizes it, so this is the figure the case actually failed on.
    let (save, close) = (n67_button("Save Settings"), n67_button("Close"));
    let each: Vec<f32> = [&save, &close]
        .iter()
        .map(|b| match &b.box_type {
            BoxType::FormControl(c) => crate::form_control_intrinsic_size(&b.style, c).0,
            _ => unreachable!(),
        })
        .collect();
    let mut group = ComputedStyle::new();
    group.display = rustkit_css::Display::Flex;
    group.column_gap = Length::Px(8.0);
    let mut g = LayoutBox::new(BoxType::Block, group);
    g.children.push(save);
    g.children.push(close);
    let want = each[0] + each[1] + 8.0;
    let got = crate::grid::own_max_content_width(&g);
    assert!(
        (got - want).abs() < 0.01,
        "a row flex container sums its items ({:?}) plus one gap = {want}, got {got}",
        each
    );
    // Named as its own claim: the two labels are the whole difference
    // between the right answer and the defect, so a contribution that
    // dropped them is not merely small, it is this exact number.
    let padding_only = 2.0 * crate::grid::horizontal_padding_border(&g.children[0].style) + 8.0;
    assert!(
        got > padding_only + 1.0,
        "the labels must be inside the sum ({got} vs the padding-only {padding_only})"
    );
}


// ---- a flex container's main-axis GAP in max-content (n69) -----------
//
// `own_max_content_width` resolved the gap by matching for `Length::Px`,
// so a `rem`, `em` or viewport gap contributed ZERO to the container's
// contribution while `layout_flex`/`layout_grid` resolved it properly. The
// two readings of the same declaration disagreed, and the intrinsic one
// was short by every gap the container has: `settings`' `.btn-group`
// (`gap: 0.5rem`) measured 8px narrow with two buttons, and that deficit
// became spurious flex shrink on the buttons inside it.
//
// Chrome 148 ground truth, measured on this seat by
// `trench/tools/n69_gap_contribution_probe.mjs` against the corpus pages
// themselves. On every container whose items are inflexible the sum rule
// closes EXACTLY, gap term included:
//
//   settings  div.checkbox-group  gap 16  n=2   container max-content 309.719
//                                              items 293.719 + gaps 16.000  residual 0.000
//   settings  div.clear-options   gap 12  n=3   container 377.469
//                                              items 353.469 + gaps 24.000  residual 0.000
//   settings  div.btn-group       gap  8  n=2   container 195.375
//                                              items 187.375 + gaps  8.000  residual 0.000
//   settings  div.btn-group       gap  8  n=3   container 346.688
//                                              items 330.688 + gaps 16.000  residual 0.000
//
// So `(n-1) * gap` is not a convention this engine picked, it is the
// number Chrome produces, and the gaps here are authored in `rem`.

/// A row flex container holding `widths.len()` inflexible block items of
/// the given content widths, with `gap` as its `column-gap`. Nothing else
/// is set, so the contribution is exactly `sum(widths) + (n-1)*gap`.
fn n69_flex_row(widths: &[f32], gap: Length) -> LayoutBox {
    let mut cs = ComputedStyle::new();
    cs.display = rustkit_css::Display::Flex;
    cs.column_gap = gap;
    let mut c = LayoutBox::new(BoxType::Block, cs);
    for w in widths {
        let mut s = ComputedStyle::new();
        s.width = Length::Px(*w);
        c.children.push(LayoutBox::new(BoxType::Block, s));
    }
    c
}

#[test]
fn a_rem_gap_contributes_to_a_flex_containers_max_content() {
    // `settings`' `.btn-group { gap: 0.5rem }`: the declaration layout
    // resolves to 8px must resolve to 8px here too.
    let c = n69_flex_row(&[100.0, 60.0], Length::Rem(0.5));
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 168.0).abs() < 0.01,
        "a 0.5rem gap is 8px in the contribution: 100 + 60 + 8 = 168, got {got} \
         (160 is the gap read as zero)"
    );
}

#[test]
fn an_em_gap_resolves_against_the_containers_own_font_size() {
    // Discriminates em from rem: at a 20px font size `0.5em` is 10, while
    // the root-relative reading would give 8. A fix that routed every
    // relative gap through the root font size passes the rem guard above
    // and fails here.
    let mut c = n69_flex_row(&[100.0, 60.0], Length::Em(0.5));
    c.style.font_size = Length::Px(20.0);
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 170.0).abs() < 0.01,
        "0.5em at a 20px font size is 10px: 100 + 60 + 10 = 170, got {got} \
         (168 is em read as rem, 160 is the gap read as zero)"
    );
}

#[test]
fn a_percentage_gap_contributes_nothing_to_an_intrinsic_contribution() {
    // css-sizing-3 §4.1: percentages resolve against ZERO when computing
    // an intrinsic size contribution. There is also no definite container
    // size at this point to resolve against, so a fix that reached for the
    // box's own used width would report a contribution that depends on the
    // layout it is an input to.
    let mut c = n69_flex_row(&[100.0, 60.0], Length::Percent(50.0));
    c.dimensions.content.width = 400.0;
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 160.0).abs() < 0.01,
        "a percentage gap contributes 0 to an intrinsic contribution: got {got} \
         (360 is 50% of the box's own used width)"
    );
}

#[test]
fn a_viewport_gap_resolves_against_the_viewport_width() {
    // Viewport units ARE definite here, so unlike a percentage they
    // resolve normally. The viewport is deliberately non-square so a
    // resolution against the height is a different number.
    let mut c = n69_flex_row(&[100.0, 60.0], Length::Vw(1.0));
    c.set_viewport(800.0, 600.0);
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 168.0).abs() < 0.01,
        "1vw of an 800px viewport is 8px: 100 + 60 + 8 = 168, got {got} \
         (166 is 1vh of the 600px height)"
    );
}

#[test]
fn a_rem_gap_is_counted_once_per_item_boundary_not_once_per_item() {
    // Three items are TWO gaps. Guarded separately from the two-item case
    // because with n=2 the off-by-one is invisible: one gap and one gap
    // per item are the same number.
    let c = n69_flex_row(&[100.0, 60.0, 40.0], Length::Rem(0.5));
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 216.0).abs() < 0.01,
        "three items are two gaps: 100 + 60 + 40 + 16 = 216, got {got} \
         (224 counts a gap per item, 200 reads the gap as zero)"
    );
}

#[test]
fn the_row_gap_is_not_the_main_axis_gap_of_a_row_flex_container() {
    // `gap: <row> <column>` sets both. A row container's MAIN axis gap is
    // `column-gap`; reading `row-gap` there is a one-word slip that is
    // invisible on the corpus, where the shorthand makes them equal.
    let mut c = n69_flex_row(&[100.0, 60.0], Length::Rem(0.5));
    c.style.row_gap = Length::Rem(4.0);
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 168.0).abs() < 0.01,
        "the column gap (8px) is the main-axis gap of a row container, got {got} \
         (224 is the 4rem row gap read instead)"
    );
}

#[test]
fn a_column_direction_flex_container_takes_the_widest_item_and_no_gap() {
    // In a column container the gaps run down the block axis, so they are
    // not part of the max-content WIDTH at all — the width is the widest
    // item. A gap term hoisted out of the row branch lands here.
    let mut c = n69_flex_row(&[100.0, 60.0], Length::Rem(0.5));
    c.style.flex_direction = rustkit_css::FlexDirection::Column;
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 100.0).abs() < 0.01,
        "a column container's max-content width is its widest item (100), got {got} \
         (108 adds the main-axis gap to a cross-axis measurement)"
    );
}

#[test]
fn a_rem_gap_does_not_reach_the_contribution_past_an_explicit_width() {
    // The gap only exists inside the flex arm, which sits below the
    // `width: Px` check. Stated as its own claim because the arm's
    // position is what keeps a specified width authoritative.
    let mut c = n69_flex_row(&[100.0, 60.0], Length::Rem(0.5));
    c.style.width = Length::Px(40.0);
    let got = crate::grid::own_max_content_width(&c);
    assert!(
        (got - 40.0).abs() < 0.01,
        "a specified border-box width is the contribution, got {got}"
    );
}


// ---- a row flex container's MIN-content main size (n70) ---------------
//
// `own_min_content_width` had no flex arm at all. Its generic walk answers
// the LARGEST block-level child and drops every gap, so a nowrap row flex
// container's min-content read one item wide: two items of 100 and 90 with
// a 16px gap measured 100 where Chrome measures 206. css-flexbox-1 §9.9.1
// computes the min-content main size exactly as the max-content main size
// with each item's MIN-content contribution in place of its max-content
// one, and the max-content arm next door already sums plus gaps.
//
// Chrome 148 ground truth, measured on all 26 gating cases by
// `trench/tools/n70_flex_fraction_probe.mjs`. 83 row flex containers were
// comparable (nowrap, no anonymous text run, laid out, and not themselves a
// flex item whose basis swallows the forced width):
//
//   sum(item min-content contributions) + (n-1)*gap + pb   closes on  81
//   largest child (what this function answered)            closes on   0
//
// The two that close on neither are the sum rule clamped UP by the
// container's own `min-width` — `settings`' `.setting-control` (140px,
// sum 110.906) and `chrome_rustkit`'s `.tab` (120px, sum 108.344). That
// clamp belongs to the caller, not to a contribution.
//
// WRAP is measured, not reasoned: on all 19 wrapping row containers in the
// corpus Chrome's min-content equals the largest child to 0.000 —
// `bg-pure`'s `.row` 130.000, `card-grid`'s `.grid` 300.000, `about`'s
// `.links` 66.406, `settings`' `.clear-options` 95.000,
// `form-elements`' `.button-row` 124.500 — because a multi-line container
// may put every item on its own line. So the arm must NOT take them.

/// A nowrap row flex container holding `widths.len()` inflexible block
/// items of those border-box widths, with `gap` as its `column-gap`.
fn n70_flex_row(widths: &[f32], gap: Length) -> LayoutBox {
    let mut cs = ComputedStyle::new();
    cs.display = rustkit_css::Display::Flex;
    cs.column_gap = gap;
    let mut c = LayoutBox::new(BoxType::Block, cs);
    for w in widths {
        let mut s = ComputedStyle::new();
        s.width = Length::Px(*w);
        c.children.push(LayoutBox::new(BoxType::Block, s));
    }
    c
}

#[test]
fn a_row_flex_containers_min_content_sums_its_items_and_gaps() {
    // The defect itself. Two items and one 0.5rem (8px) gap.
    let c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 198.0).abs() < 0.01,
        "100 + 90 + 8 = 198, got {got} (100 is the largest child, which is \
         what the generic walk answers with no flex arm; 190 reads the rem \
         gap as zero)"
    );
}

#[test]
fn min_content_sums_the_items_min_content_not_their_max_content() {
    // The arm must read the MIN-content contribution of each item. A
    // wrappable two-word text item's min-content is its longest word and
    // its max-content is the whole run, so an arm that called
    // `estimate_max_content_width` (the neighbouring function, six lines
    // away and textually near-identical) passes every guard above and
    // fails here. Expected is computed through the per-child helpers rather
    // than hardcoded, so the guard does not depend on this seat's advances.
    let mut cs = ComputedStyle::new();
    cs.display = rustkit_css::Display::Flex;
    cs.column_gap = Length::Px(10.0);
    let mut c = LayoutBox::new(BoxType::Block, cs);
    let mut ts = ComputedStyle::new();
    ts.font_size = Length::Px(16.0);
    c.children.push(LayoutBox::new(
        BoxType::Text("wrappable words here".to_string()),
        ts.clone(),
    ));
    c.children
        .push(LayoutBox::new(BoxType::Text("another run".to_string()), ts));
    let want: f32 = c
        .children
        .iter()
        .map(crate::grid::estimate_min_content_width)
        .sum::<f32>()
        + 10.0;
    let max_sum: f32 = c
        .children
        .iter()
        .map(crate::grid::estimate_max_content_width)
        .sum::<f32>()
        + 10.0;
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        max_sum > want + 1.0,
        "the fixture must be able to tell min from max (min {want}, max {max_sum})"
    );
    assert!(
        (got - want).abs() < 0.01,
        "min-content sums the items' MIN-content ({want}), got {got} \
         (the max-content sum is {max_sum})"
    );
}

#[test]
fn a_wrapping_row_flex_container_min_content_takes_its_widest_item() {
    // Measured on 19 corpus containers: a multi-line container may put
    // every item on its own line, so its min-content main size is the
    // largest contribution with NO gap term. An arm that ignores
    // `flex-wrap` reports 198 here.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    c.style.flex_wrap = rustkit_css::FlexWrap::Wrap;
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 100.0).abs() < 0.01,
        "a wrapping container's min-content is its widest item (100), got {got} \
         (198 applies the single-line sum rule to a multi-line container)"
    );
}

#[test]
fn a_column_flex_container_min_content_takes_its_widest_item() {
    // In a column container width is the CROSS axis, so the main-axis gaps
    // are not part of it and the items do not sum. A sum hoisted out of the
    // row branch lands here.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    c.style.flex_direction = rustkit_css::FlexDirection::Column;
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 100.0).abs() < 0.01,
        "a column container's min-content width is its widest item (100), got {got} \
         (198 sums a cross-axis measurement and adds a main-axis gap)"
    );
}

#[test]
fn three_items_are_two_gaps_in_min_content() {
    // With n=2 one gap and one gap per item are the same number, so the
    // off-by-one is only visible from three items up.
    let c = n70_flex_row(&[100.0, 90.0, 40.0], Length::Rem(0.5));
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 246.0).abs() < 0.01,
        "three items are two gaps: 100 + 90 + 40 + 16 = 246, got {got} \
         (254 counts a gap per item, 230 reads the gap as zero)"
    );
}

#[test]
fn the_row_gap_is_not_the_main_axis_gap_in_min_content() {
    // `gap: <row> <column>` sets both, and the corpus authors the shorthand
    // so they are equal there — a `row_gap` slip is invisible on the pages
    // and only a fixture can separate them.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    c.style.row_gap = Length::Rem(4.0);
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 198.0).abs() < 0.01,
        "the column gap (8px) is a row container's main-axis gap, got {got} \
         (254 is the 4rem row gap read instead)"
    );
}

#[test]
fn a_percentage_gap_contributes_nothing_to_the_min_content_sum() {
    // css-sizing-3 §4.1: percentages resolve against zero when computing an
    // intrinsic contribution. Reaching for the box's own used width would
    // make the contribution depend on the layout it is an input to.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Percent(50.0));
    c.dimensions.content.width = 400.0;
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 190.0).abs() < 0.01,
        "a percentage gap contributes 0 to an intrinsic contribution: got {got} \
         (390 is 50% of the box's own used width)"
    );
}

#[test]
fn an_out_of_flow_child_is_not_a_flex_item_in_min_content() {
    // css-flexbox-1 §4: an absolutely-positioned child is not a flex item,
    // so it contributes neither its width NOR a gap slot. `settings`'
    // `.toggle-slider { position: absolute }` is the corpus's instance —
    // counting it made a `label.toggle` read 48px wider than Chrome.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    let mut abs_style = ComputedStyle::new();
    abs_style.width = Length::Px(500.0);
    abs_style.position = rustkit_css::Position::Absolute;
    let mut abs_child = LayoutBox::new(BoxType::Block, abs_style);
    abs_child.position = crate::Position::Absolute;
    c.children.push(abs_child);
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 198.0).abs() < 0.01,
        "an out-of-flow child is neither a width nor a gap slot: 100 + 90 + 8 = 198, \
         got {got} (706 counts its width and a third gap slot, 206 counts only \
         the extra gap)"
    );
}

#[test]
fn a_whitespace_only_text_child_takes_no_gap_slot_in_min_content() {
    // css-flexbox-1 §4 wraps a contiguous text run in an anonymous flex
    // item, but a white-space-only run is not rendered and is not an item.
    // It contributes 0 width either way, so the only thing this guard can
    // catch is the GAP SLOT — which is why it asserts the total and not the
    // child's own contribution.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    let mut ws = ComputedStyle::new();
    ws.font_size = Length::Px(16.0);
    c.children
        .insert(1, LayoutBox::new(BoxType::Text("   \n ".to_string()), ws));
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 198.0).abs() < 0.01,
        "a white-space-only run takes no gap slot: 100 + 90 + 8 = 198, got {got} \
         (206 gives it a slot)"
    );
}

#[test]
fn the_items_inline_margins_are_inside_the_min_content_sum() {
    // An item's contribution is its OUTER size. `settings`' checkbox items
    // carry a 7px inline margin, so dropping margins here understates every
    // `label.toggle` and `label.checkbox-label` in the corpus.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    c.children[0].style.margin_left = Length::Px(5.0);
    c.children[0].style.margin_right = Length::Px(6.0);
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 209.0).abs() < 0.01,
        "the item's inline margins are inside the sum: 100 + 5 + 6 + 90 + 8 = 209, \
         got {got} (198 drops them, 203 counts one side)"
    );
}

#[test]
fn the_containers_own_padding_and_border_are_added_to_the_min_content_sum() {
    // The items sum to a CONTENT width and the function answers a BORDER
    // box, exactly as the max-content arm does.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    c.style.padding_left = Length::Px(11.0);
    c.style.padding_right = Length::Px(12.0);
    c.style.border_left_width = Length::Px(2.0);
    c.style.border_right_width = Length::Px(3.0);
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 226.0).abs() < 0.01,
        "the container's own padding and border are added: 198 + 11 + 12 + 2 + 3 = 226, \
         got {got} (198 answers a content box)"
    );
}

#[test]
fn a_specified_width_still_wins_over_the_min_content_flex_sum() {
    // The arm sits BELOW the `width: Px` check, like the max-content arm's.
    // Stated as its own claim because the arm's POSITION is what keeps a
    // specified width authoritative, and position is not something the
    // other guards can see.
    let mut c = n70_flex_row(&[100.0, 90.0], Length::Rem(0.5));
    c.style.width = Length::Px(40.0);
    let got = crate::grid::own_min_content_width(&c);
    assert!(
        (got - 40.0).abs() < 0.01,
        "a specified border-box width is the contribution, got {got}"
    );
}

// ---- a form control's MIN-content contribution (n68) -----------------
//
// n67 gave `own_max_content_width` a FormControl arm and left
// `own_min_content_width` without one, so a control's min-content was its
// padding box alone. Min-content is used as a FLOOR — css-flexbox-1 §4.5
// automatic minimum size, and shrink-to-fit — so the effect was not a
// too-small preferred width but a control allowed to shrink past its own
// text. Chrome 148, measured on this seat:
//
//   button "Save Changes", padding 8px 16px + 1px border
//     min-content 90.031  = widest word "Changes" 56.047 + 34
//     max-content 125.844 = whole label        91.844 + 34
//   an inline-block <span> with the same padding and label: IDENTICAL.
//   two such buttons in a `display: flex; width: 120px` line:
//     Chrome floors them at 90.031 / 77.594 and OVERFLOWS the line.
//
// The span row is the load-bearing one: it says a button's min-content is
// the ordinary text rule, so these guards assert against a measured word
// advance rather than against a number copied out of Chrome.

/// A button with the author padding+border of `settings`' `.btn` (34px),
/// big enough that the padding box ALONE still looks like a plausible
/// width — a bare control could not tell the defect from the fix.
fn n68_button(label: &str) -> LayoutBox {
    let mut s = ComputedStyle::new();
    s.box_sizing = BoxSizing::BorderBox;
    s.font_size = Length::Px(13.6);
    s.padding_left = Length::Px(16.0);
    s.padding_right = Length::Px(16.0);
    s.border_left_width = Length::Px(1.0);
    s.border_right_width = Length::Px(1.0);
    // What the cascade flags for an author padding and border (CB3c): without it the button
    // takes the UA's per-side values instead.
    s.padding_declared = [true; 4];
    s.border_declared = [true; 4];
    LayoutBox::new(
        BoxType::FormControl(FormControlType::Button {
            label: label.to_string(),
            button_type: "button".to_string(),
        }),
        s,
    )
}

/// The advance of `word` in a box's own font — the quantity Chrome's
/// min-content rule is stated in, measured with the same shaper layout
/// uses so the guard does not hardcode this seat's font stack.
fn n68_advance(b: &LayoutBox, word: &str) -> f32 {
    let font_size = match b.style.font_size {
        Length::Px(px) => px,
        _ => 16.0,
    };
    crate::measure_text_advanced(
        word,
        &b.style.font_family,
        font_size,
        b.style.font_weight,
        b.style.font_style,
    )
    .width
}

#[test]
fn a_buttons_min_content_is_its_widest_word_not_its_whole_label() {
    let b = n68_button("Save Changes");
    let padding_border = crate::grid::horizontal_padding_border(&b.style);
    let widest_word = n68_advance(&b, "Changes");
    let whole_label = n68_advance(&b, "Save Changes");
    // Fixture integrity: the three candidate answers must be distinct, or
    // the assert below cannot tell the rule from either wrong answer.
    assert!(
        widest_word > 1.0 && whole_label > widest_word + 1.0,
        "fixture: the label must have a strictly widest word \
         (word {widest_word}, label {whole_label})"
    );
    let got = crate::grid::own_min_content_width(&b);
    assert!(
        (got - (widest_word + padding_border)).abs() < 0.01,
        "a button's min-content is its widest word plus padding+border \
         ({} = {widest_word} + {padding_border}), got {got} \
         (the whole label would be {}, the padding box alone {padding_border})",
        widest_word + padding_border,
        whole_label + padding_border
    );
}

#[test]
fn a_buttons_min_content_is_strictly_narrower_than_its_max_content() {
    // Stated as its own claim because it is the PROPERTY the floor needs:
    // a min-content that merely equals max-content still floors, but at
    // the wrong place, and an assert on one number alone cannot see that.
    let b = n68_button("Save Changes");
    let min = crate::grid::own_min_content_width(&b);
    let max = crate::grid::own_max_content_width(&b);
    assert!(
        min < max - 1.0 && min > crate::grid::horizontal_padding_border(&b.style) + 1.0,
        "a two-word button sits strictly between its padding box and its \
         whole label (min {min}, max {max})"
    );
}

#[test]
fn a_single_word_button_has_the_same_min_and_max_content() {
    // "Cancel" has no soft-wrap opportunity, so Chrome gives 77.594 for
    // both. A rule that always subtracted "the last word" would fail here.
    let b = n68_button("Cancel");
    let min = crate::grid::own_min_content_width(&b);
    let max = crate::grid::own_max_content_width(&b);
    assert!(
        (min - max).abs() < 0.01,
        "a one-word button cannot wrap, so min == max (min {min}, max {max})"
    );
}

#[test]
fn a_nowrap_button_carries_its_whole_label_into_min_content() {
    // `white-space: nowrap` removes the wrap opportunity, so the widest
    // unbreakable unit is the entire label. This is what makes the button
    // arm a TEXT rule rather than a "strip the last word" rule.
    let mut b = n68_button("Save Changes");
    b.style.white_space = rustkit_css::WhiteSpace::Nowrap;
    let min = crate::grid::own_min_content_width(&b);
    let max = crate::grid::own_max_content_width(&b);
    assert!(
        (min - max).abs() < 0.01,
        "under nowrap a button's min-content is its whole label \
         (min {min}, max {max})"
    );
}

#[test]
fn a_bare_buttons_min_content_keeps_the_ua_well() {
    // With no author padding or border the composition falls back to the UA's (6 px padding
    // and 2 px border a side, 16 in all: CB3c, Chrome for Testing 148), and it must still be
    // there under min-content: otherwise a bare button floors at its bare text and paints
    // over its own border.
    let mut b = n68_button("Save Changes");
    b.style.padding_declared = [false; 4];
    b.style.border_declared = [false; 4];
    let widest_word = n68_advance(&b, "Changes");
    let got = crate::grid::own_min_content_width(&b);
    let ua = UA_BUTTON_PADDING_H + UA_BUTTON_BORDER_H;
    assert!(
        (got - (widest_word + ua)).abs() < 0.01,
        "a bare button's min-content is its widest word plus the UA's {ua} px, got {got}"
    );
}

#[test]
fn controls_that_cannot_wrap_have_min_content_equal_to_max_content() {
    // Chrome on this seat: input 185/185, padded input 215/215, select
    // 137/137, textarea 182/182, checkbox 13, range 129. None of them has
    // a soft-wrap opportunity, so delegating is the rule and not a
    // shortcut — and the delegation must take the WIDTH, not the height.
    let mut s = ComputedStyle::new();
    s.box_sizing = BoxSizing::BorderBox;
    s.font_size = Length::Px(13.6);
    let controls = [
        FormControlType::TextInput {
            input_type: "text".to_string(),
            size: 20,
            value: String::new(),
            placeholder: String::new(),
        },
        FormControlType::Select {
            size: 1,
            options: vec!["A longer option text".to_string(), "Short".to_string()],
            selected_index: None,
            selected: Vec::new(),
        },
        FormControlType::TextArea {
            rows: 2,
            cols: 20,
            value: String::new(),
            placeholder: String::new(),
        },
        FormControlType::Checkbox { checked: false },
    ];
    for control in controls {
        let b = LayoutBox::new(BoxType::FormControl(control.clone()), s.clone());
        let intrinsic = crate::form_control_intrinsic_size(&b.style, &control);
        let min = crate::grid::own_min_content_width(&b);
        assert!(
            (min - intrinsic.0).abs() < 0.01,
            "{control:?}: min-content is the control's intrinsic WIDTH \
             {} (its height is {}), got {min}",
            intrinsic.0,
            intrinsic.1
        );
        assert!(
            (min - crate::grid::own_max_content_width(&b)).abs() < 0.01,
            "{control:?}: min-content == max-content, got {min}"
        );
    }
}

#[test]
fn an_explicit_pixel_width_wins_over_a_buttons_min_content() {
    // The arm sits BELOW the `width: Px` check. Moving it above would
    // re-size every explicitly sized control from its text — and this is
    // the guard n67's M4 probe proved can be left green by a mutation
    // aimed at the wrong one of two textually identical blocks.
    let mut b = n68_button("Save Changes");
    b.style.width = Length::Px(40.0);
    let got = crate::grid::own_min_content_width(&b);
    assert!(
        (got - 40.0).abs() < 0.01,
        "a specified border-box width is the min-content contribution, got {got}"
    );
}

#[test]
fn a_flex_items_automatic_minimum_floors_a_button_at_its_widest_word() {
    // The consumer-level claim, and the one the defect was actually about:
    // css-flexbox-1 §4.5 floors a `min-width: auto` item at its
    // min-content size. Chrome overflows a 120px line rather than shrink
    // two buttons below 90.031 and 77.594; RustKit gave 72.17 and 39.84
    // because the floor it consulted was the padding box.
    //
    // Asserted by LAYING THE LINE OUT rather than by calling
    // `own_min_content_width` a fourth time, so an arm that satisfies the
    // sizing guards but is never reached from the floor still fails here.
    let (save, cancel) = (n68_button("Save Changes"), n68_button("Cancel"));
    let want_save =
        n68_advance(&save, "Changes") + crate::grid::horizontal_padding_border(&save.style);
    let want_cancel =
        n68_advance(&cancel, "Cancel") + crate::grid::horizontal_padding_border(&cancel.style);
    // Fixture integrity: the line must be narrower than the two floors, or
    // flex never shrinks and the guard passes without exercising anything.
    let line = 120.0;
    assert!(
        want_save + want_cancel > line + 1.0,
        "fixture: the floors ({want_save} + {want_cancel}) must overflow the \
         {line}px line"
    );

    let mut cs = ComputedStyle::new();
    cs.display = rustkit_css::Display::Flex;
    cs.box_sizing = BoxSizing::BorderBox;
    let mut container = LayoutBox::new(BoxType::Block, cs);
    container.children.push(save);
    container.children.push(cancel);
    let containing = Dimensions {
        content: Rect::new(0.0, 0.0, line, 40.0),
        ..Default::default()
    };
    crate::flex::layout_flex_container(&mut container, &containing);

    for (item, want, name) in [
        (&container.children[0], want_save, "Save Changes"),
        (&container.children[1], want_cancel, "Cancel"),
    ] {
        let got = item.dimensions.border_box().width;
        assert!(
            (got - want).abs() < 0.01,
            "flex must not shrink the {name:?} button below its min-content \
             {want}; got {got} (the padding box alone is {})",
            crate::grid::horizontal_padding_border(&item.style)
        );
    }
}

#[test]
fn shrink_to_fit_never_returns_a_negative_width() {
    // `own_*_content_width` has early returns that answer WITHOUT adding
    // padding+border back — `display: none` answers 0, a text box answers
    // its bare text width — so subtracting it can go negative. Neither is
    // reachable from `calculate_block_width` today (a `display: none` box
    // is never laid out, and a text box never takes the block-width
    // path), which is precisely why the clamps need a test that calls the
    // free function directly. Without them this returns -80.
    let mut b = stf_box(Position::Fixed, None, None);
    b.style.display = rustkit_css::Display::None;
    b.style.padding_left = Length::Px(40.0);
    b.style.padding_right = Length::Px(40.0);
    assert_eq!(shrink_to_fit_content_width(&b, 1000.0), 0.0);
}

#[test]
fn the_shrink_to_fit_predicate_reads_position_and_both_offsets() {
    let none = PositionOffsets::default();
    let both = PositionOffsets {
        left: Some(0.0),
        right: Some(0.0),
        ..Default::default()
    };
    let left_only = PositionOffsets {
        left: Some(0.0),
        ..Default::default()
    };
    for p in [Position::Absolute, Position::Fixed] {
        assert!(auto_width_shrinks_to_fit(p, &none));
        assert!(auto_width_shrinks_to_fit(p, &left_only));
        assert!(!auto_width_shrinks_to_fit(p, &both));
    }
    for p in [Position::Static, Position::Relative, Position::Sticky] {
        assert!(!auto_width_shrinks_to_fit(p, &none));
        assert!(!auto_width_shrinks_to_fit(p, &left_only));
    }
}

#[test]
fn a_percentage_offset_counts_as_specified_for_the_stretch_test() {
    // `set_offsets` drops percentages (they need the containing block);
    // `resolved_offsets` puts them back. Reading raw `offsets` here would
    // shrink a `left: 0%; right: 0%` overlay that must stretch.
    let mut b = stf_box(Position::Absolute, None, None);
    b.style.left = Some(Length::Percent(0.0));
    b.style.right = Some(Length::Percent(0.0));
    assert_eq!(
        stf_width(b, 1000.0),
        1000.0,
        "percentage insets must be seen as specified"
    );
}

#[test]
fn test_auto_margins_overconstrained_stay_zero() {
    // Box wider than its container: no free space to distribute
    let mut style = ComputedStyle::new();
    style.width = Length::Px(1400.0);
    style.margin_left = Length::Auto;
    style.margin_right = Length::Auto;
    let mut layout_box = LayoutBox::new(BoxType::Block, style);
    layout_box.calculate_block_width(&containing_1000());
    assert_eq!(layout_box.dimensions.margin.left, 0.0);
    assert_eq!(layout_box.dimensions.margin.right, 0.0);
}

/// A vertical-align:top atomic inline taller than the strut SWALLOWS
/// it (CSS2 §10.8): the line box is exactly the box's height. The old
/// accounting extended strut_descent below every bottom-edge-baseline
/// box regardless of alignment — sticky-scroll's nowrap card row read
/// +6.8px tall and shifted every later sibling. Driven through BOTH
/// children paths (the collapse twin the engine uses, and the plain
/// twin flex item re-layout uses).
#[test]
fn vertical_align_top_atomic_swallows_the_strut() {
    for use_collapse in [true, false] {
        let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
        let mut ib = ComputedStyle::new();
        ib.display = rustkit_css::Display::InlineBlock;
        ib.width = Length::Px(200.0);
        ib.height = Length::Px(120.0);
        ib.vertical_align = rustkit_css::VerticalAlign::Top;
        parent.children.push(LayoutBox::new(BoxType::Block, ib));

        let cb = Dimensions {
            content: Rect::new(0.0, 0.0, 800.0, 600.0),
            ..Default::default()
        };
        if use_collapse {
            let mut mc = MarginCollapseContext::new();
            let mut fc = FloatContext::new();
            parent.layout_with_collapse(&cb, &mut mc, &mut fc);
        } else {
            parent.layout(&cb);
        }
        let h = parent.dimensions.content.height;
        assert!(
            (h - 120.0).abs() < 0.1,
            "top-aligned 120px inline-block must make a 120px line \
             (collapse={use_collapse}), got {h} — 123.7 means the strut \
             descent was stacked under a box that swallows it"
        );
    }
}

/// NEGATIVE CONTROL: the BASELINE-aligned case keeps the strut descent
/// under the box — the behaviour Chrome shows and the settings-toggle
/// pin depends on. The vertical-align gate must not leak into it.
// Pixel expectations calibrated on the macOS system font (Core Text
// metrics); on Windows the DirectWrite face has different ascent/descent
// rounding, so the whole-pixel sums differ. Windows expectations are a
// follow-up (hiwave-windows #89).
#[cfg(target_os = "macos")]
#[test]
fn baseline_aligned_atomic_still_extends_strut() {
    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut ib = ComputedStyle::new();
    ib.display = rustkit_css::Display::InlineBlock;
    ib.width = Length::Px(200.0);
    ib.height = Length::Px(120.0);
    parent.children.push(LayoutBox::new(BoxType::Block, ib));
    let strut = parent.inline_strut_descent();
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    parent.layout_with_collapse(&cb, &mut mc, &mut fc);
    let h = parent.dimensions.content.height;
    assert!(
        (h - (120.0 + strut)).abs() < 0.1,
        "baseline-aligned box must keep strut descent below it: \
         expected {}, got {h}",
        120.0 + strut
    );
}

/// A non-replaced inline's rect is its CONTENT AREA centered by
/// half-leading (§10.6.1/§10.8.1) while the LINE still advances by
/// line-height. Chrome's rects agree; reporting the line box instead
/// put 24.9% of all Gate A rows on inline elements.
#[test]
fn inline_rect_is_content_area_centered_in_its_line() {
    let mut parent = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut a_style = ComputedStyle::new();
    a_style.display = rustkit_css::Display::Inline;
    a_style.line_height = rustkit_css::LineHeight::Number(1.5);
    a_style.font_size = Length::Px(16.0);
    // A text child so the line has content and flushes (a plain inline's
    // `width` is not honoured: INLINE-SIZE-IGNORED).
    let mut a = LayoutBox::new(BoxType::Inline, a_style.clone());
    a.children.push(LayoutBox::new(BoxType::Text("x".to_string()), a_style));
    let (content, half) = a.inline_content_area();
    assert!(
        content < 24.0 * 0.9,
        "content area must be font-based, got {content}"
    );
    parent.children.push(a);

    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    parent.layout_with_collapse(&cb, &mut mc, &mut fc);

    let parent_top = parent.dimensions.content.y;
    let child = &parent.children[0].dimensions;
    assert!(
        (child.content.height - content).abs() < 0.1,
        "inline rect height must be the content area {content}, got {}",
        child.content.height
    );
    assert!(
        (child.content.y - parent_top - half).abs() < 0.1,
        "inline rect must sit a half-leading ({half}) below the line top, \
         got relative y {}",
        child.content.y - parent_top
    );
    assert!(
        (parent.dimensions.content.height - 24.0).abs() < 0.1,
        "the LINE must still advance by line-height 24, got {} — \
         16-ish means the advance was coupled to the shrunken rect",
        parent.dimensions.content.height
    );
}

/// Sibling margins inside a FLEX ITEM must collapse (CSS 2.1 §8.3.1):
/// the item establishes an independent formatting context, but its own
/// in-flow children still collapse among themselves. Driven through
/// layout_with_collapse — the entry the engine actually uses — so this
/// exercises the flex re-layout path (flex.rs) that used to re-stack
/// children with layout_block_children and re-sum every seam.
#[test]
fn flex_item_children_collapse_sibling_margins() {
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut flex_style = ComputedStyle::new();
    flex_style.display = rustkit_css::Display::Flex;
    let mut flex = LayoutBox::new(BoxType::Block, flex_style);
    let mut item = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut a_style = ComputedStyle::new();
    a_style.height = Length::Px(50.0);
    a_style.margin_bottom = Length::Px(20.0);
    let mut b_style = ComputedStyle::new();
    b_style.height = Length::Px(50.0);
    b_style.margin_top = Length::Px(20.0);
    item.children.push(LayoutBox::new(BoxType::Block, a_style));
    item.children.push(LayoutBox::new(BoxType::Block, b_style));
    flex.children.push(item);
    root.children.push(flex);

    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    root.layout_with_collapse(&cb, &mut mc, &mut fc);

    let item = &root.children[0].children[0];
    let a = &item.children[0].dimensions;
    let b = &item.children[1].dimensions;
    let gap = b.content.y - (a.content.y + a.content.height);
    assert!(
        (gap - 20.0).abs() < 0.1,
        "adjacent 20/20 margins inside a flex item must collapse to 20, \
         got gap {gap} (40 = summed, the pre-fix behaviour)"
    );
}

/// Same contract for a GRID ITEM. The grid re-stack loop (grid.rs
/// Phase 9) used to advance current_y by margin_bottom and then add the
/// next child's full margin_top — block flow re-implemented without
/// collapse, overwriting the collapsed pre-pass. Unequal margins pin
/// max() semantics, not just "not summed".
#[test]
fn grid_item_children_collapse_sibling_margins() {
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut grid_style = ComputedStyle::new();
    grid_style.display = rustkit_css::Display::Grid;
    let mut grid = LayoutBox::new(BoxType::Block, grid_style);
    let mut item = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut a_style = ComputedStyle::new();
    a_style.height = Length::Px(50.0);
    a_style.margin_bottom = Length::Px(20.0);
    let mut b_style = ComputedStyle::new();
    b_style.height = Length::Px(50.0);
    b_style.margin_top = Length::Px(8.0);
    item.children.push(LayoutBox::new(BoxType::Block, a_style));
    item.children.push(LayoutBox::new(BoxType::Block, b_style));
    grid.children.push(item);
    root.children.push(grid);

    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    root.layout_with_collapse(&cb, &mut mc, &mut fc);

    let item = &root.children[0].children[0];
    let a = &item.children[0].dimensions;
    let b = &item.children[1].dimensions;
    let gap = b.content.y - (a.content.y + a.content.height);
    assert!(
        (gap - 20.0).abs() < 0.1,
        "20/8 margins inside a grid item must collapse to max()=20, \
         got gap {gap} (28 = summed, 8 = wrong side won)"
    );
}

/// NEGATIVE CONTROL, both directions: plain block flow collapsed
/// correctly before this fix and must keep doing so — a regression here
/// means the fix leaked outside the flex/grid item paths it targets.
#[test]
fn plain_block_flow_still_collapses_sibling_margins() {
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut a_style = ComputedStyle::new();
    a_style.height = Length::Px(50.0);
    a_style.margin_bottom = Length::Px(20.0);
    let mut b_style = ComputedStyle::new();
    b_style.height = Length::Px(50.0);
    b_style.margin_top = Length::Px(20.0);
    root.children.push(LayoutBox::new(BoxType::Block, a_style));
    root.children.push(LayoutBox::new(BoxType::Block, b_style));

    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 600.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    root.layout_with_collapse(&cb, &mut mc, &mut fc);

    let a = &root.children[0].dimensions;
    let b = &root.children[1].dimensions;
    let gap = b.content.y - (a.content.y + a.content.height);
    assert!(
        (gap - 20.0).abs() < 0.1,
        "plain-flow sibling collapse regressed: got gap {gap}"
    );
}

// ---- CSS 2.1 §8.3.1 parent/child through-collapse (n43) ----
// Shapes are css-selectors §1: `.section-title{margin-bottom:10px}`
// followed by an unpadded `.test-child` whose first child has
// `margin-top:4px` — Chrome lays that child at max(10, 4) below the
// title, RustKit laid it at 10 + 4.

fn n43_block(height: Option<f32>, mt: f32, mb: f32) -> LayoutBox {
    let mut s = ComputedStyle::new();
    if let Some(h) = height {
        s.height = Length::Px(h);
    }
    s.margin_top = Length::Px(mt);
    s.margin_bottom = Length::Px(mb);
    LayoutBox::new(BoxType::Block, s)
}

fn n43_layout(root: &mut LayoutBox) {
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 0.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    let mut fc = FloatContext::new();
    root.layout_with_collapse(&cb, &mut mc, &mut fc);
}

#[test]
fn a_first_childs_top_margin_collapses_through_an_open_parent() {
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.children.push(n43_block(Some(20.0), 0.0, 10.0)); // title
    let mut wrapper = n43_block(None, 0.0, 0.0);
    wrapper.children.push(n43_block(Some(30.0), 4.0, 0.0));
    root.children.push(wrapper);
    n43_layout(&mut root);

    let wrapper = &root.children[1];
    let child = &wrapper.children[0];
    assert!(
        (wrapper.dimensions.content.y - 30.0).abs() < 0.1,
        "wrapper sits at title bottom + max(10, 4) = 30, got {}",
        wrapper.dimensions.content.y
    );
    assert!(
        (child.dimensions.content.y - 30.0).abs() < 0.1,
        "first child's 4px collapsed through the wrapper: y must be 30, got {} (34 = summed)",
        child.dimensions.content.y
    );
    assert!(
        (wrapper.dimensions.content.height - 30.0).abs() < 0.1,
        "the collapsed margin is outside the wrapper: height 30, got {}",
        wrapper.dimensions.content.height
    );
}

#[test]
fn the_chain_collapses_through_two_open_wrappers() {
    // section-title (mb 10) / wrapper / wrapper / nested-child (mt 4)
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.children.push(n43_block(Some(20.0), 0.0, 10.0));
    let mut outer = n43_block(None, 0.0, 0.0);
    let mut inner = n43_block(None, 0.0, 0.0);
    inner.children.push(n43_block(Some(30.0), 4.0, 0.0));
    outer.children.push(inner);
    root.children.push(outer);
    n43_layout(&mut root);

    let leaf = &root.children[1].children[0].children[0];
    assert!(
        (leaf.dimensions.content.y - 30.0).abs() < 0.1,
        "4px collapses through both wrappers to max(10, 4): y 30, got {}",
        leaf.dimensions.content.y
    );
    assert!(
        (root.children[1].dimensions.content.height - 30.0).abs() < 0.1,
        "neither wrapper grows by the escaped margin, got {}",
        root.children[1].dimensions.content.height
    );
}

#[test]
fn a_last_childs_bottom_margin_collapses_through_and_adjoins_the_next_sibling() {
    // wrapper > child (h 30, mb 4), then next (mt 2): Chrome puts next at
    // 30 + max(4, 2) = 34 and the wrapper stays 30 tall.
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut wrapper = n43_block(None, 0.0, 0.0);
    wrapper.children.push(n43_block(Some(30.0), 0.0, 4.0));
    root.children.push(wrapper);
    root.children.push(n43_block(Some(10.0), 2.0, 0.0));
    n43_layout(&mut root);

    let wrapper = &root.children[0];
    let next = &root.children[1];
    assert!(
        (wrapper.dimensions.content.height - 30.0).abs() < 0.1,
        "wrapper height excludes the through-collapsed margin: 30, got {}",
        wrapper.dimensions.content.height
    );
    assert!(
        (next.dimensions.content.y - 34.0).abs() < 0.1,
        "next sibling at 30 + max(4, 2) = 34, got {} (32 = the 4px was dropped)",
        next.dimensions.content.y
    );
    // The ul case: two escaped margins (first + last) around a stack of items
    // must not inflate the parent — css-selectors §5 `.list-items` was +2.
    assert!(
        (root.dimensions.content.height - 44.0).abs() < 0.1,
        "root content = 34 + 10 = 44, got {}",
        root.dimensions.content.height
    );
}

#[test]
fn a_padded_parent_keeps_its_first_childs_margin_inside() {
    // NEGATIVE CONTROL: padding-top closes the edge (§8.3.1).
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.children.push(n43_block(Some(20.0), 0.0, 10.0));
    let mut wrapper = n43_block(None, 0.0, 0.0);
    wrapper.style.padding_top = Length::Px(15.0);
    wrapper.children.push(n43_block(Some(30.0), 4.0, 0.0));
    root.children.push(wrapper);
    n43_layout(&mut root);

    let wrapper = &root.children[1];
    let child = &wrapper.children[0];
    assert!(
        (wrapper.dimensions.content.y - 45.0).abs() < 0.1,
        "wrapper content at 20 + 10 + 15 = 45, got {}",
        wrapper.dimensions.content.y
    );
    assert!(
        (child.dimensions.content.y - 49.0).abs() < 0.1,
        "child keeps its 4px inside the padded wrapper: 49, got {}",
        child.dimensions.content.y
    );
}

#[test]
fn a_flex_item_keeps_both_edge_margins_inside() {
    // A flex item is a formatting root: its children's margins never
    // escape it (css-flexbox-1 §4), in the pre-pass or the real pass.
    let mut root_style = ComputedStyle::new();
    root_style.display = rustkit_css::Display::Flex;
    let mut root = LayoutBox::new(BoxType::Block, root_style);
    let mut item = n43_block(None, 0.0, 0.0);
    item.children.push(n43_block(Some(20.0), 10.0, 6.0));
    root.children.push(item);
    n43_layout(&mut root);

    let item = &root.children[0];
    let child = &item.children[0];
    assert!(
        (item.dimensions.content.height - 36.0).abs() < 0.1,
        "flex item content = 10 + 20 + 6 = 36, got {}",
        item.dimensions.content.height
    );
    assert!(
        (child.dimensions.content.y - item.dimensions.content.y - 10.0).abs() < 0.1,
        "child sits 10px inside the item, got offset {}",
        child.dimensions.content.y - item.dimensions.content.y
    );
}

#[test]
fn the_root_element_does_not_collapse_with_body() {
    // html > body(mt 8) > h1(mt 21.44): the engine marks html a
    // formatting root, so body sits at 21.44 under html's top edge and
    // html stays at 0 (Chrome: body.getBoundingClientRect().top = 21.44).
    let mut html = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut body = n43_block(None, 8.0, 8.0);
    body.children.push(n43_block(Some(30.0), 21.44, 0.0));
    html.children.push(body);
    let cb = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 0.0),
        ..Default::default()
    };
    let mut mc = MarginCollapseContext::new();
    mc.children_are_formatting_roots = true;
    let mut fc = FloatContext::new();
    html.layout_with_collapse(&cb, &mut mc, &mut fc);

    assert!(
        (html.dimensions.content.y).abs() < 0.1,
        "html at 0, got {}",
        html.dimensions.content.y
    );
    let body = &html.children[0];
    assert!(
        (body.dimensions.content.y - 21.44).abs() < 0.1,
        "body's 8 and h1's 21.44 collapse to 21.44, got {}",
        body.dimensions.content.y
    );
    assert!(
        (body.children[0].dimensions.content.y - 21.44).abs() < 0.1,
        "h1 shares body's top edge, got {}",
        body.children[0].dimensions.content.y
    );
}

#[test]
fn a_form_control_carries_its_author_margins_in_the_line() {
    // css-selectors §6: `button{padding:8px 16px; margin:4px}` — Chrome's
    // row is 4 + 31 + 4 = 39; the margins were never resolved (row 33.5).
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    let mut s = ComputedStyle::new();
    s.display = rustkit_css::Display::InlineBlock;
    s.margin_top = Length::Px(4.0);
    s.margin_bottom = Length::Px(4.0);
    s.margin_left = Length::Px(4.0);
    s.margin_right = Length::Px(4.0);
    s.padding_top = Length::Px(8.0);
    s.padding_bottom = Length::Px(8.0);
    let button = LayoutBox::new(
        BoxType::FormControl(FormControlType::Button {
            label: "Active".to_string(),
            button_type: "button".to_string(),
        }),
        s,
    );
    root.children.push(button);
    n43_layout(&mut root);

    let b = &root.children[0];
    assert!(
        (b.dimensions.margin.top - 4.0).abs() < 0.01
            && (b.dimensions.margin.left - 4.0).abs() < 0.01,
        "margins resolved from style, got {:?}",
        b.dimensions.margin
    );
    assert!(
        (b.dimensions.content.y - 4.0).abs() < 0.1
            && (b.dimensions.content.x - 4.0).abs() < 0.1,
        "the control sits inside its margins, got ({}, {})",
        b.dimensions.content.x,
        b.dimensions.content.y
    );
    let control_h = b.dimensions.content.height;
    assert!(
        root.dimensions.content.height >= control_h + 8.0 - 0.1,
        "the line counts both vertical margins: >= {} + 8, got {}",
        control_h,
        root.dimensions.content.height
    );
}

