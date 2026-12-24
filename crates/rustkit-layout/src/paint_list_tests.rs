use super::*;

#[test]
fn test_a_styled_drop_down_composes_its_arrow_well_with_author_padding() {
    // settings.html `select { padding: .5rem .75rem; border: 1px solid;
    // font-size: .85rem }`: Chrome for Testing 148 builds #theme
    // ("System") 92 x 35 — ceil(widest option) + a 20px arrow well +
    // the author's horizontal padding and border, and an inner line of
    // round(ascent) + round(descent) + 2 plus the vertical padding and
    // border. RustKit built widest + 24 (69.8) and the text line (33).
    // Bare at the UA font the same rule gives Chrome's 60 / 137 / 67.
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(13.6);
    style.font_family = "Arial".to_string();
    style.padding_top = Length::Px(8.0);
    style.padding_bottom = Length::Px(8.0);
    style.padding_left = Length::Px(12.0);
    style.padding_right = Length::Px(12.0);
    for side in [
        &mut style.border_top_width,
        &mut style.border_right_width,
        &mut style.border_bottom_width,
        &mut style.border_left_width,
    ] {
        *side = Length::Px(1.0);
    }
    let select = |options: &[&str]| FormControlType::Select {
        options: options.iter().map(|o| o.to_string()).collect(),
        selected_index: None,
        size: 0,
        selected: Vec::new(),
    };
    // Width only: the menulist's +2 inner height needs `appearance`
    // (an `appearance: none` select has none), which RustKit does not
    // carry, so the height stays the text line (33 here, Chrome 35).
    assert_eq!(
        form_control_intrinsic_size(&style, &select(&["Dark", "Light", "System"])).0,
        92.0
    );

    let mut bare = ComputedStyle::new();
    bare.font_size = Length::Px(40.0 / 3.0);
    bare.font_family = "Arial".to_string();
    for (options, want) in [
        (&["Select"][..], 60.0),
        (&["A longer option text"][..], 137.0),
        (&["Dark", "Light", "System"][..], 67.0),
    ] {
        let (w, h) = form_control_intrinsic_size(&bare, &select(options));
        assert_eq!((w, h), (want, 19.0), "{options:?}");
    }
}

#[test]
fn test_an_emoji_label_lifts_a_styled_buttons_line() {
    // report.html `.export-btn { padding: .5rem 1rem; font-size: .875rem }`:
    // Chrome for Testing 148 builds "Export as JSON" 32 tall and
    // "📱 Share to Social" 39 — Blink unites the emoji's fallback face into
    // the label's `normal` line (Arial 14px 16 -> 23), as it does for any
    // text line. RustKit composed every button from the primary face's
    // line alone (32), and the flex row stretched none of them to 39.
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(14.0);
    style.font_family = "Arial".to_string();
    style.padding_top = Length::Px(8.0);
    style.padding_bottom = Length::Px(8.0);
    style.padding_left = Length::Px(16.0);
    style.padding_right = Length::Px(16.0);
    // The same guard as the n40 test: a platform whose text measurement does not
    // unite the emoji's fallback face into the line has nothing to lift (Windows).
    let arial = measure_text_advanced("x", "Arial", 14.0, rustkit_css::FontWeight(400), rustkit_css::FontStyle::Normal);
    let united = measure_text_advanced("\u{1F4F1} x", "Arial", 14.0, rustkit_css::FontWeight(400), rustkit_css::FontStyle::Normal);
    if arial.ascent <= 0.0 || united.ascent <= arial.ascent + 1.0 {
        eprintln!("SKIP: this platform does not unite fallback faces into a line");
        return;
    }
    // The page declares `border: none` too (the cascade flags both axes, CB3b).
    style.padding_v_declared = true;
    style.border_v_declared = true;
    style.padding_declared = [true; 4];
    style.border_declared = [true; 4];
    let plain = FormControlType::Button {
        label: "Export as JSON".to_string(),
        button_type: "button".to_string(),
    };
    let emoji = FormControlType::Button {
        label: "\u{1F4F1} Share to Social".to_string(),
        button_type: "button".to_string(),
    };
    assert_eq!(form_control_intrinsic_size(&style, &plain).1, 32.0);
    // The united line is the fallback face's: Apple Color Emoji lifts the
    // label to 23 on macOS (39), Segoe UI Emoji to 19 on Windows (Chrome for
    // Testing 148 win64 builds report's "\u{1F504} Export" button 35 tall
    // beside the plain ones' 32).
    let emoji_button = if cfg!(windows) { 35.0 } else { 39.0 };
    assert_eq!(form_control_intrinsic_size(&style, &emoji).1, emoji_button);
}

#[test]
fn test_a_non_ascii_button_label_goes_through_the_same_three_part_sum() {
    // Prometheus nit 1 on #1037: the non-ASCII branch kept the old rule (no UA border when
    // padding was declared, `line-height` ignored). The label only changes the LINE (the
    // fallback face united with `normal`); padding and border are the same sum. Deterministic
    // on any machine: a declared line-height wins over the fallback face, so the emoji label
    // is exactly the ASCII label's height; and a bare emoji button is never shorter than a
    // bare ASCII one (its line is `normal` united with the fallback).
    let button = |label: &str| FormControlType::Button {
        label: label.to_string(),
        button_type: "button".to_string(),
    };
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(16.0);
    style.font_family = "Arial".to_string();
    style.line_height = rustkit_css::LineHeight::Px(20.0);
    style.line_height_declared = true; // the cascade flags a line-height on the button itself
    let ascii = form_control_intrinsic_size(&style, &button("Share")).1;
    let emoji = form_control_intrinsic_size(&style, &button("\u{1F4F1} Share")).1;
    assert_eq!(ascii, 20.0 + UA_BUTTON_PADDING_V + UA_BUTTON_BORDER_V, "ascii: line + UA padding + UA border");
    assert_eq!(emoji, ascii, "a declared line-height wins over the fallback face");
    style.padding_top = Length::Px(8.0);
    style.padding_bottom = Length::Px(8.0);
    style.padding_v_declared = true;
    style.padding_declared = [true, false, true, false];
    let emoji_padded = form_control_intrinsic_size(&style, &button("\u{1F4F1} Share")).1;
    assert_eq!(emoji_padded, 20.0 + 16.0 + UA_BUTTON_BORDER_V, "declared padding keeps the UA border");
    let bare = ComputedStyle::new();
    let bare_ascii = form_control_intrinsic_size(&bare, &button("Share")).1;
    let bare_emoji = form_control_intrinsic_size(&bare, &button("\u{1F4F1} Share")).1;
    assert!(bare_emoji >= bare_ascii, "an emoji label is never shorter: {bare_emoji} vs {bare_ascii}");
}

#[test]
#[ignore = "BACKLOG (Prometheus #1037 nit 3): not measured on Chrome CfT 148 yet"]
fn backlog_a_fully_declared_input_and_select_box_is_line_plus_author_padding_and_border() {
    // `fully_declared` (padding AND border declared, zero and `none` included) now also reaches
    // `<input>` and `<select>`, which used to keep the 19 px blob when the declared values were
    // all zero. The new rule is the CSS box model (normal line + 0 + 0 = 15 at the UA font).
    // Unpinned until Chrome CfT 148 gives the number for `input{padding:0;border:none}` and
    // the select equivalent; then replace the 15.0 below with it and drop `ignore`.
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(40.0 / 3.0);
    style.font_family = "Arial".to_string();
    style.padding_v_declared = true;
    style.border_v_declared = true;
    style.padding_declared = [true; 4];
    style.border_declared = [true; 4];
    let input = FormControlType::TextInput {
        value: String::new(),
        placeholder: String::new(),
        input_type: "text".to_string(),
        size: 20,
    };
    assert_eq!(form_control_intrinsic_size(&style, &input).1, 15.0);
}

#[test]
fn one_declared_side_does_not_drop_the_ua_part_of_the_other_sides() {
    // `padding-top: 0` alone keeps the UA bottom padding in Chrome (1 px), and `padding-left: 0`
    // alone keeps the right at 6 (CB3c, Chrome for Testing 148: `x` is 18 wide, 24 tall). The
    // cascade flags per side, so only the declared side is the author's.
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(16.0);
    style.font_family = "Arial".to_string();
    style.padding_top = Length::Px(0.0);
    style.padding_declared = [true, false, false, false];
    style.padding_v_declared = true;
    let button = FormControlType::Button { label: "Go".to_string(), button_type: "button".to_string() };
    let h = form_control_intrinsic_size(&style, &button).1;
    assert_eq!(h, 18.0 + 1.0 + UA_BUTTON_BORDER_V, "line 18 + the UA 1px bottom padding + the UA border");
    let mut left = ComputedStyle::new();
    left.font_size = Length::Px(16.0);
    left.font_family = "Arial".to_string();
    left.padding_left = Length::Px(0.0);
    left.padding_declared = [false, false, false, true];
    let x = FormControlType::Button { label: "x".to_string(), button_type: "button".to_string() };
    let w = form_control_intrinsic_size(&left, &x).0;
    assert_eq!(w, 8.0 + 6.0 + 0.0 + UA_BUTTON_BORDER_H, "x (8) + the UA right 6 + no left + the UA 2 + 2 border");
}

#[test]
fn test_styled_button_composes_its_font_line_with_author_padding() {
    // flex-positioning `.btn { padding: 8px 16px; border: none; font-size:
    // 14px }`: Chrome builds label + 32 wide and 16 + 16 = 32 tall (the
    // control font's normal line, not font_size + 1), and the flex path
    // must size it from the same function as block flow.
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(14.0);
    style.padding_top = Length::Px(8.0);
    style.padding_bottom = Length::Px(8.0);
    style.padding_left = Length::Px(16.0);
    style.padding_right = Length::Px(16.0);
    // The cascade flags a declared side (CB3b): `padding` and `border: none` are both the
    // author's here, so no UA padding or border is added to the 14px line + 16.
    style.padding_v_declared = true;
    style.border_v_declared = true;
    style.padding_declared = [true; 4];
    style.border_declared = [true; 4];
    let control = FormControlType::Button {
        label: "Save".to_string(),
        button_type: "button".to_string(),
    };
    let (w, h) = form_control_intrinsic_size(&style, &control);
    let label = measure_text_advanced(
        "Save",
        &style.font_family,
        14.0,
        style.font_weight,
        style.font_style,
    )
    .width;
    assert_eq!(w, label + 32.0);
    assert_eq!(h, normal_line_height(&style, 14.0) + 16.0);
    assert_eq!(h.fract(), 0.0, "a normal line is whole pixels, got {h}");
}

#[test]
fn test_baseline_seat_floors_the_leading_above_whole_pixel_metrics() {
    // about's `.card p`: 16px system font (ascent 15.47, descent 3.38) on
    // a 27.2px line. Chrome's ink baseline is line top + 19 on all three
    // paragraphs above the fold (tops 430.0 / 469.19 / 535.56 -> rows
    // 449 / 488 / 555); the fractional seat 4.18 + 15.47 put the first
    // two one row low.
    let seat = blink_baseline_offset(27.2, 15.46875, 3.375);
    assert_eq!(seat, 19.0);
    assert_eq!((430.0_f32 + seat).round(), 449.0);
    assert_eq!((469.1875_f32 + seat).round(), 488.0);
    assert_eq!((535.5625_f32 + seat).round(), 555.0);
}

#[test]
fn test_inline_content_area_shift_leaves_text_in_its_line_slot() {
    // `<span><strong>HxHx</strong></span>` on a 16px/32px line: both
    // inline rects sit a half-leading (7) below the line top, as in Chrome
    // (147 for a line at 140); the text leaf stays at the line top, where
    // paint seats it from the run's own leading. Translating it as well
    // painted the word 7px under the rest of the line.
    let style = ComputedStyle::new();
    let mut text = LayoutBox::new(BoxType::Text("HxHx".to_string()), style.clone());
    text.dimensions.content.y = 140.0;
    let mut strong = LayoutBox::new(BoxType::Inline, style.clone());
    strong.dimensions.content.y = 140.0;
    strong.children.push(text);
    let mut span = LayoutBox::new(BoxType::Inline, style);
    span.dimensions.content.y = 140.0;
    span.children.push(strong);

    span.shift_inline_content_area(7.0);

    assert_eq!(span.dimensions.content.y, 147.0);
    assert_eq!(span.children[0].dimensions.content.y, 147.0);
    assert_eq!(span.children[0].children[0].dimensions.content.y, 140.0);
}

#[test]
fn test_small_font_inline_drops_to_the_line_baseline() {
    // `<p>HxHx <span class="small">HxHx</span></p>`, 16px/32px Arial with
    // an 11px span: Chrome seats the span's content area at line top + 11
    // (repro inline-baseline-drop.html: p at 20, span rect at 31) — its
    // slot one pixel below the line top, so both baselines share a row.
    // The align pass left every non-atomic inline at the line top.
    let mut body = ComputedStyle::new();
    body.font_size = Length::Px(16.0);
    body.line_height = rustkit_css::LineHeight::Px(32.0);
    let mut small = body.clone();
    small.font_size = Length::Px(11.0);

    let mut text = LayoutBox::new(BoxType::Text("HxHx ".to_string()), body.clone());
    text.dimensions.content.y = 100.0;
    text.dimensions.content.height = 32.0;
    let mut inner = LayoutBox::new(BoxType::Text("HxHx".to_string()), small.clone());
    inner.dimensions.content.y = 100.0;
    inner.dimensions.content.height = 32.0;
    let mut span = LayoutBox::new(BoxType::Inline, small.clone());
    span.dimensions.content.y = 100.0;
    span.children.push(inner);
    let (_, half_leading) = span.inline_content_area();
    span.shift_inline_content_area(half_leading);

    let mut line = vec![text, span];
    LayoutBox::apply_vertical_align(&mut line, &body);

    let drop = LayoutBox::text_line_box_extents(&body).0
        - LayoutBox::text_line_box_extents(&small).0;
    assert!(drop > 0.0, "the 16px strut sits above an 11px run, got {drop}");
    assert_eq!(drop.fract(), 0.0, "whole-pixel seats, got {drop}");
    assert_eq!(line[0].dimensions.content.y, 100.0, "the strut-font text does not move");
    assert_eq!(line[1].children[0].dimensions.content.y, 100.0 + drop);
    assert_eq!(line[1].dimensions.content.y, 100.0 + half_leading + drop);
}

#[test]
#[cfg_attr(windows, ignore = "pins Chrome-on-macOS metrics of the macOS system font (a 15px content area at 12px); Arial gives 14")]
fn test_negative_half_leading_inline_keeps_the_line_baseline() {
    // report.html `.stat-value { font-size: 2rem; line-height: 1 }` with
    // a 12px `<span class=time-format>`: Chrome for Testing 148 (probe
    // tf.html, line at 100) gives the span a 15px rect at 116, the
    // baseline minus SimpleFontData's rounded ascent (11.6 -> 12), on
    // the same baseline (128 = 100 + 28) as the 32px "0". The 12px line
    // is 3px shorter than its content area, so the half-leading is
    // negative (floor(-1.5) = -2) and the rect sits ABOVE its text slot
    // (118 = 128 - 10). RustKit reported 14.13 at a fractional offset
    // and, skipping the negative shift while the line read the slot as
    // rect - half-leading, seated the whole line a pixel high (the six
    // report rows' only in-viewport geometry diff).
    let mut big = ComputedStyle::new();
    big.font_size = Length::Px(32.0);
    big.font_weight = rustkit_css::FontWeight::BOLD;
    big.font_family = "-apple-system, BlinkMacSystemFont, sans-serif".to_string();
    big.line_height = rustkit_css::LineHeight::Number(1.0);
    let mut small = big.clone();
    small.font_size = Length::Px(12.0);
    small.font_weight = rustkit_css::FontWeight::NORMAL;

    // Windows: the stack is Arial there (Chrome does not know
    // BlinkMacSystemFont), measured in Chrome for Testing 148 win64 with a
    // zero-height inline-block on each baseline: the 32px bold seat is 27
    // (round ascent 29, half-leading floor(-2) = -2), the 12px seat 10, the
    // 12px span 14 tall at half-leading floor(-1) = -1, its rect 16 below the
    // line on baseline 27, so its text slot at 117 and its rect at 116.
    let (seat, content_area, slot) = if cfg!(windows) { (27.0, (14.0, -1.0), 117.0) } else { (28.0, (15.0, -2.0), 118.0) };
    assert_eq!(LayoutBox::text_line_box_extents(&big).0, seat, "32px bold strut seat");
    assert_eq!(LayoutBox::text_line_box_extents(&small).0, 10.0, "12px seat in a 12px line");

    let mut text = LayoutBox::new(BoxType::Text("0".to_string()), big.clone());
    text.dimensions.content.y = 100.0;
    text.dimensions.content.height = 32.0;
    let mut inner = LayoutBox::new(BoxType::Text("m".to_string()), small.clone());
    inner.dimensions.content.y = 100.0;
    inner.dimensions.content.height = 12.0;
    let mut span = LayoutBox::new(BoxType::Inline, small.clone());
    span.dimensions.content.y = 100.0;
    span.children.push(inner);
    let (content, half_leading) = span.inline_content_area();
    assert_eq!((content, half_leading), content_area, "Chrome 148: 15 tall, floor(-1.5) (Windows: 14, floor(-1))");
    span.shift_inline_content_area(half_leading);

    let mut line = vec![text, span];
    LayoutBox::apply_vertical_align(&mut line, &big);

    assert_eq!(line[0].dimensions.content.y, 100.0, "the strut-font text stays");
    assert_eq!(line[1].children[0].dimensions.content.y, slot, "span text slot: baseline 128 - 10 (Windows 127 - 10)");
    assert_eq!(line[1].dimensions.content.y, 116.0, "span rect: baseline 128 - 12");
}

#[test]
fn test_line_of_only_small_inlines_keeps_its_line_top() {
    // A line whose only member is an inline: its rect sits a half-leading
    // below the slot, and reading the rect as the line top would push the
    // baseline — and the span — down by that half-leading again.
    let mut body = ComputedStyle::new();
    body.font_size = Length::Px(16.0);
    body.line_height = rustkit_css::LineHeight::Px(32.0);

    let mut inner = LayoutBox::new(BoxType::Text("HxHx".to_string()), body.clone());
    inner.dimensions.content.y = 100.0;
    let mut span = LayoutBox::new(BoxType::Inline, body.clone());
    span.dimensions.content.y = 100.0;
    span.children.push(inner);
    let (_, half_leading) = span.inline_content_area();
    span.shift_inline_content_area(half_leading);

    let mut line = vec![span];
    LayoutBox::apply_vertical_align(&mut line, &body);

    assert_eq!(line[0].children[0].dimensions.content.y, 100.0);
    assert_eq!(line[0].dimensions.content.y, 100.0 + half_leading);
}

#[test]
fn test_inline_member_feeds_the_line_box_extents() {
    // The same line is 33px in Chrome, not 32: the small span's slot hangs
    // 12 below a baseline the strut puts 21 down.
    let mut body = ComputedStyle::new();
    body.font_size = Length::Px(16.0);
    body.line_height = rustkit_css::LineHeight::Px(32.0);
    let mut small = body.clone();
    small.font_size = Length::Px(11.0);
    let span = LayoutBox::new(BoxType::Inline, small.clone());
    assert_eq!(
        span.line_member_baseline_extents(&body),
        Some(LayoutBox::text_line_box_extents(&small))
    );
}

#[test]
fn test_baseline_seat_without_leading_is_the_rounded_ascent() {
    // `normal` lines (no leading) already agreed with Chrome: the logo
    // (64px, 61.875 / 13.5 on a 76px line) and the 14px badge.
    assert_eq!(blink_baseline_offset(76.0, 61.875, 13.5), 62.0);
    assert_eq!(blink_baseline_offset(17.0, 13.535156, 2.953125), 14.0);
    // Negative leading is signed, then floored (n57 + #209): 15 + 3 on a
    // 16px line leaves -1 above, so the baseline is 14, not the clamped 15.
    assert_eq!(blink_baseline_offset(16.0, 15.46875, 3.375), 14.0);
}

/// The one tile a no-repeat url background paints in a 300x200 box,
/// for a 240x210 image.
fn url_background_tile(size: rustkit_css::BackgroundSize) -> Rect {
    url_background_tile_at(size, rustkit_css::BackgroundPosition::default())
}

fn url_background_tile_at(
    size: rustkit_css::BackgroundSize,
    position: rustkit_css::BackgroundPosition,
) -> Rect {
    let mut style = ComputedStyle::new();
    style.background_layers = vec![rustkit_css::BackgroundLayer {
        image: rustkit_css::BackgroundImage::Url("dinosaur.png".to_string()),
        size,
        position,
        repeat: rustkit_css::BackgroundRepeat::NoRepeat,
        ..Default::default()
    }];
    let mut card = LayoutBox::new(BoxType::Block, style);
    card.dimensions.content = Rect::new(10.0, 20.0, 300.0, 200.0);

    let list = DisplayList::build(&card);
    let (rect, size, position, offset, repeat) = list
        .commands
        .iter()
        .find_map(|c| match c {
            DisplayCommand::BackgroundImage { rect, size, position, offset, repeat, .. } => {
                Some((*rect, size.clone(), *position, *offset, *repeat))
            }
            _ => None,
        })
        .expect("a url background must emit a BackgroundImage command");
    let tiles = background_tiles(rect, &size, position, offset, repeat, 240.0, 210.0);
    assert_eq!(tiles.len(), 1, "{tiles:?}");
    tiles[0]
}

#[test]
fn test_url_background_percentage_size_resolves_against_its_box() {
    // Percentages ride the Explicit variant as negative values. The
    // gradient lane resolves them (calculate_background_rect); the url
    // lane passed them through, so `background-size: 50% auto` reached
    // the painter as a -50px image and painted nothing (Chrome paints
    // it 150 wide, 131.25 tall in a 300x200 box).
    let tile = url_background_tile(rustkit_css::BackgroundSize::Explicit {
        width: Some(-50.0),
        height: None,
    });
    assert_eq!((tile.x, tile.y, tile.width, tile.height), (10.0, 20.0, 150.0, 131.25));

    // `auto 100%`: the height is the box's, the width keeps the ratio.
    let tile = url_background_tile(rustkit_css::BackgroundSize::Explicit {
        width: None,
        height: Some(-100.0),
    });
    assert_eq!((tile.y, tile.height), (20.0, 200.0));
    assert!((tile.width - 200.0 * 240.0 / 210.0).abs() < 0.01, "{tile:?}");

    // Control: a px size is not a percentage.
    let tile = url_background_tile(rustkit_css::BackgroundSize::Explicit {
        width: Some(100.0),
        height: Some(50.0),
    });
    assert_eq!((tile.width, tile.height), (100.0, 50.0));
}

#[test]
fn test_url_background_px_position_offsets_the_image() {
    // `background-position: 10px 20px` reached the painter as 0 0 (the
    // px arm was "handled in rendering", which never happened), so a
    // sprite sheet always showed its top-left cell.
    let px = rustkit_css::BackgroundPositionValue::Px;
    let size = rustkit_css::BackgroundSize::Explicit {
        width: Some(100.0),
        height: Some(50.0),
    };
    let tile = url_background_tile_at(
        size.clone(),
        rustkit_css::BackgroundPosition { x: px(10.0), y: px(20.0) },
    );
    assert_eq!((tile.x, tile.y, tile.width, tile.height), (20.0, 40.0, 100.0, 50.0));

    // A sprite cell: negative offsets pull the image up and left.
    let tile = url_background_tile_at(
        size.clone(),
        rustkit_css::BackgroundPosition { x: px(-40.0), y: px(-30.0) },
    );
    assert_eq!((tile.x, tile.y), (-30.0, -10.0));

    // Mixed: px on one axis, a percentage on the other.
    let tile = url_background_tile_at(
        size,
        rustkit_css::BackgroundPosition {
            x: px(10.0),
            y: rustkit_css::BackgroundPositionValue::Percent(1.0),
        },
    );
    assert_eq!((tile.x, tile.y), (20.0, 170.0));
}

#[test]
fn test_url_background_far_edge_offset_is_a_percentage_plus_px() {
    // `right 5px bottom 10px`: on the far edges, then back by the
    // offsets. 100x50 image in the 300x200 box at 10,20.
    let calc = |percent, px| rustkit_css::BackgroundPositionValue::Calc { percent, px };
    let size = rustkit_css::BackgroundSize::Explicit {
        width: Some(100.0),
        height: Some(50.0),
    };
    let tile = url_background_tile_at(
        size.clone(),
        rustkit_css::BackgroundPosition { x: calc(1.0, -5.0), y: calc(1.0, -10.0) },
    );
    assert_eq!((tile.x, tile.y, tile.width, tile.height), (205.0, 160.0, 100.0, 50.0));

    // `calc(50% + 4px)` on one axis.
    let tile = url_background_tile_at(
        size,
        rustkit_css::BackgroundPosition {
            x: calc(0.5, 4.0),
            y: rustkit_css::BackgroundPositionValue::Percent(0.0),
        },
    );
    assert_eq!((tile.x, tile.y), (114.0, 20.0));
}

#[test]
fn test_oversized_gradient_paint_is_clipped_to_its_box() {
    // The gradient-backgrounds "-45deg Rainbow" card: `background-size:
    // 400% 400%` scales the gradient IMAGE; the paint stays inside the
    // border box. Without a clip the 4x rect painted in full — square
    // corners, covering the neighbouring cards. Geometry was verified
    // exact against Chrome (227x180 both sides); only paint escaped.
    let mut style = ComputedStyle::new();
    style.background_layers = vec![rustkit_css::BackgroundLayer {
        image: rustkit_css::BackgroundImage::Gradient(rustkit_css::Gradient::Linear(
            rustkit_css::LinearGradient {
                direction: rustkit_css::GradientDirection::Angle(-45.0),
                stops: vec![
                    rustkit_css::ColorStop {
                        color: Color {
                            r: 238,
                            g: 119,
                            b: 82,
                            a: 1.0,
                        },
                        position: None,
                    },
                    rustkit_css::ColorStop {
                        color: Color {
                            r: 35,
                            g: 213,
                            b: 171,
                            a: 1.0,
                        },
                        position: None,
                    },
                ],
                repeating: false,
            },
        )),
        // Percentages ride the Explicit variant as negative values:
        // -400.0 => container * 4.0 (see calculate_background_rect).
        size: rustkit_css::BackgroundSize::Explicit {
            width: Some(-400.0),
            height: Some(-400.0),
        },
        ..Default::default()
    }];

    let mut card = LayoutBox::new(BoxType::Block, style);
    card.dimensions.content = Rect::new(533.0, 400.0, 227.0, 180.0);

    let list = DisplayList::build(&card);
    let container = card.dimensions.border_box();

    let push = list.commands.iter().position(|c| matches!(c, DisplayCommand::PushClip(r) if (r.x - container.x).abs() < 0.5 && (r.width - container.width).abs() < 0.5));
    let grad = list.commands.iter().position(
        |c| matches!(c, DisplayCommand::LinearGradient { rect, .. } if rect.width > 900.0),
    );
    let pop = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::PopClip));

    let (push, grad, pop) = (
        push.expect("oversized gradient must push a clip at its own box"),
        grad.expect("gradient must still paint at the scaled 4x rect (the zoomed slice)"),
        pop.expect("clip must be popped"),
    );
    assert!(
        push < grad && grad < pop,
        "order must be PushClip < gradient < PopClip, got {push}/{grad}/{pop}"
    );
}

#[test]
fn test_normal_size_gradient_pushes_no_clip() {
    // Control: an auto-sized gradient fills exactly its box; adding a
    // clip there would be noise (and would mask a future regression in
    // the needs_clip predicate by making the clip unconditional).
    let mut style = ComputedStyle::new();
    style.background_layers = vec![rustkit_css::BackgroundLayer {
        image: rustkit_css::BackgroundImage::Gradient(rustkit_css::Gradient::Linear(
            rustkit_css::LinearGradient {
                direction: rustkit_css::GradientDirection::ToBottom,
                stops: vec![
                    rustkit_css::ColorStop {
                        color: Color {
                            r: 0,
                            g: 0,
                            b: 0,
                            a: 1.0,
                        },
                        position: None,
                    },
                    rustkit_css::ColorStop {
                        color: Color {
                            r: 255,
                            g: 255,
                            b: 255,
                            a: 1.0,
                        },
                        position: None,
                    },
                ],
                repeating: false,
            },
        )),
        ..Default::default()
    }];
    let mut card = LayoutBox::new(BoxType::Block, style);
    card.dimensions.content = Rect::new(0.0, 0.0, 227.0, 180.0);

    let list = DisplayList::build(&card);
    assert!(
        !list
            .commands
            .iter()
            .any(|c| matches!(c, DisplayCommand::PushClip(_))),
        "a gradient that fits its box must not push a clip"
    );
}

// ---------- P1's residual: the scaled gradient's clip carries the radius ----------
//
// gradient-backgrounds' `.linear-6`: `background-size: 400% 400%` on a
// `.gradient-box { border-radius: 16px }`. The clip that stops the 4x rect
// bleeding over its neighbours was a plain rect, so the card painted its
// own fill square into the four corner notches where Chrome shows the page
// behind. Gate B auto-failed three of those corners as `missing_clip` on
// the macOS board of 2026-09-08 — 36 notch px, the whole board's only
// discrete failure.

/// A `.gradient-box`-shaped card: `background-size: 400% 400%`, optionally
/// under a uniform `border-radius`.
fn scaled_gradient_card(radius_px: f32) -> LayoutBox {
    let mut style = ComputedStyle::new();
    if radius_px > 0.0 {
        style.border_top_left_radius =
            rustkit_css::CornerRadius::circular(Length::Px(radius_px));
        style.border_top_right_radius =
            rustkit_css::CornerRadius::circular(Length::Px(radius_px));
        style.border_bottom_right_radius =
            rustkit_css::CornerRadius::circular(Length::Px(radius_px));
        style.border_bottom_left_radius =
            rustkit_css::CornerRadius::circular(Length::Px(radius_px));
    }
    style.background_layers = vec![rustkit_css::BackgroundLayer {
        image: rustkit_css::BackgroundImage::Gradient(rustkit_css::Gradient::Linear(
            rustkit_css::LinearGradient {
                direction: rustkit_css::GradientDirection::Angle(-45.0),
                stops: vec![
                    rustkit_css::ColorStop {
                        color: Color {
                            r: 238,
                            g: 119,
                            b: 82,
                            a: 1.0,
                        },
                        position: None,
                    },
                    rustkit_css::ColorStop {
                        color: Color {
                            r: 35,
                            g: 213,
                            b: 171,
                            a: 1.0,
                        },
                        position: None,
                    },
                ],
                repeating: false,
            },
        )),
        // Percentages ride Explicit as negatives: -400.0 => container * 4.
        size: rustkit_css::BackgroundSize::Explicit {
            width: Some(-400.0),
            height: Some(-400.0),
        },
        ..Default::default()
    }];

    let mut card = LayoutBox::new(BoxType::Block, style);
    card.dimensions.content = Rect::new(533.0, 400.0, 227.0, 180.0);
    card
}

#[test]
fn a_scaled_gradient_under_a_radius_is_clipped_at_that_radius() {
    let card = scaled_gradient_card(16.0);
    let container = card.dimensions.border_box();
    let list = DisplayList::build(&card);

    let rounded = list.commands.iter().find_map(|c| match c {
        DisplayCommand::PushClipRounded { rect, radius } => Some((*rect, *radius)),
        _ => None,
    });
    let (rect, radius) =
        rounded.expect("a scaled gradient under a radius must push a ROUNDED clip");

    assert!(
        (rect.x - container.x).abs() < 0.5
            && (rect.y - container.y).abs() < 0.5
            && (rect.width - container.width).abs() < 0.5
            && (rect.height - container.height).abs() < 0.5,
        "the clip is the box, not the 4x rect: {rect:?} vs {container:?}"
    );
    // Every corner, not just the one a single notch happens to expose.
    assert_eq!(
        (
            radius.top_left,
            radius.top_right,
            radius.bottom_right,
            radius.bottom_left
        ),
        (
            CornerRadius::circular(16.0),
            CornerRadius::circular(16.0),
            CornerRadius::circular(16.0),
            CornerRadius::circular(16.0)
        ),
        "the clip must carry the box's own radius on all four corners"
    );
    assert!(
        !list
            .commands
            .iter()
            .any(|c| matches!(c, DisplayCommand::PushClip(_))),
        "a square clip at the same box would cut the notches back off"
    );
}

#[test]
fn a_scaled_gradient_under_a_radius_still_paints_the_zoomed_slice() {
    // The clip must not become the paint rect: `background-size: 400%`
    // shows a 4x-zoomed slice, and a gradient re-fitted to the container
    // would be a different image that happens to have round corners.
    let card = scaled_gradient_card(16.0);
    let list = DisplayList::build(&card);

    let push = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::PushClipRounded { .. }))
        .expect("rounded clip");
    let grad = list
        .commands
        .iter()
        .position(
            |c| matches!(c, DisplayCommand::LinearGradient { rect, .. } if rect.width > 900.0),
        )
        .expect("gradient must still paint at the scaled 4x rect");
    let pop = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::PopClip))
        .expect("clip must be popped");
    assert!(
        push < grad && grad < pop,
        "order must be PushClipRounded < gradient < PopClip, got {push}/{grad}/{pop}"
    );
}

#[test]
fn a_scaled_gradient_with_square_corners_keeps_its_square_clip() {
    // Control: the radius is what makes the clip rounded. A square card
    // must not start paying for a rounded clip it has no corners for.
    let card = scaled_gradient_card(0.0);
    let list = DisplayList::build(&card);
    assert!(
        list.commands
            .iter()
            .any(|c| matches!(c, DisplayCommand::PushClip(_))),
        "a scaled gradient with no radius still needs its square clip"
    );
    assert!(
        !list
            .commands
            .iter()
            .any(|c| matches!(c, DisplayCommand::PushClipRounded { .. })),
        "no radius, no rounded clip"
    );
}

// ==================== text-overflow: ellipsis ====================
//
// css-overflow-3 §5.1. The chrome's `.tab-title` / `.url-text`, the
// shelf's `.command-item-name`, settings' `.cellar-item-*`: `white-space:
// nowrap; overflow: hidden; text-overflow: ellipsis`. n35 made the clip
// real, which cut those titles hard; the ellipsis is the visible half.

const ELLIPSIS_TEXT: &str = "The quick brown fox jumps over the lazy dog";

/// root → block(`width` wide, at x=10) → text. The block is NOT the root
/// (the root never clips, §11.1.1).
fn ellipsis_tree(
    width: f32,
    text_overflow: rustkit_css::TextOverflow,
    overflow: rustkit_css::Overflow,
    wrap_in_inline: bool,
) -> LayoutBox {
    let mut style = ComputedStyle::new();
    style.white_space = rustkit_css::WhiteSpace::Nowrap;
    let mut root = LayoutBox::new(BoxType::Block, style.clone());
    root.dimensions.content = Rect::new(0.0, 0.0, 800.0, 600.0);

    let mut block_style = style.clone();
    block_style.overflow_x = overflow;
    block_style.overflow_y = overflow;
    block_style.text_overflow = text_overflow;
    let mut block = LayoutBox::new(BoxType::Block, block_style);
    block.dimensions.content = Rect::new(10.0, 10.0, width, 20.0);

    let mut text = LayoutBox::new(BoxType::Text(ELLIPSIS_TEXT.to_string()), style.clone());
    text.dimensions.content = Rect::new(10.0, 10.0, width, 20.0);

    if wrap_in_inline {
        let mut inline = LayoutBox::new(BoxType::Inline, style);
        inline.dimensions.content = Rect::new(10.0, 10.0, width, 20.0);
        inline.children.push(text);
        block.children.push(inline);
    } else {
        block.children.push(text);
    }
    root.children.push(block);
    root
}

/// (text, x, advances) of every Text command.
fn text_commands(list: &DisplayList) -> Vec<(String, f32, Option<Vec<f32>>)> {
    list.commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::Text {
                text, x, advances, ..
            } => Some((text.clone(), *x, advances.clone())),
            _ => None,
        })
        .collect()
}

// ==================== negative leading + seat face (n57) ====================

/// root → block → text run in `family` at `font_size` with `line_height`;
/// returns `(content_y, y_cmd, ascent_cmd)` of the one Text command.
fn seat_probe(
    family: &str,
    font_size: f32,
    line_height: rustkit_css::LineHeight,
    text: &str,
) -> (f32, f32, f32) {
    let mut style = ComputedStyle::new();
    style.font_family = family.to_string();
    style.font_size = Length::Px(font_size);
    style.line_height = line_height;
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.dimensions.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut text_box = LayoutBox::new(BoxType::Text(text.to_string()), style);
    text_box.dimensions.content = Rect::new(20.0, 100.0, 600.0, font_size);
    root.children.push(text_box);
    let list = DisplayList::build(&root);
    let cmd = list
        .commands
        .iter()
        .find_map(|c| match c {
            DisplayCommand::Text { y, ascent, .. } => Some((*y, ascent.expect("ascent"))),
            _ => None,
        })
        .expect("one Text command");
    (100.0, cmd.0, cmd.1)
}

#[test]
fn test_half_leading_is_signed() {
    assert_eq!(half_leading(24.0, 15.0, 3.0), 3.0);
    assert_eq!(half_leading(16.0, 15.0, 3.0), -1.0);
    assert!((half_leading(40.0, 38.67, 8.44) + 3.555).abs() < 1e-3);
}

/// `line-height: 1` on a face whose content area exceeds 1em (Arial:
/// 0.905 + 0.212 = 1.117em): the run's y_cmd sits ABOVE its content top
/// by half the overflow, so the baseline lands where Chrome's does
/// (32px bold Arial in a 32px line: top + 29 − 2 = top + 27; a zero
/// floor put it at top + 29).
#[test]
fn test_negative_leading_seats_the_baseline_above_the_line_top() {
    let (top, y, ascent) = seat_probe("Arial", 32.0, rustkit_css::LineHeight::Number(1.0), "Arial");
    let m = measure_text_advanced("x", "Arial", 32.0, rustkit_css::FontWeight(400), rustkit_css::FontStyle::Normal);
    if m.ascent <= 0.0 {
        return; // no Arial on this machine: nothing to seat against
    }
    let content = m.ascent + m.descent;
    assert!(content > 32.0, "Arial's content area exceeds 1em: {content}");
    // Paint seats the baseline at round(y + ascent): Blink's whole-pixel
    // seat with the signed leading floored (29 + floor((32 - 36) / 2)).
    let expected = top + blink_baseline_offset(32.0, m.ascent, m.descent);
    assert_eq!((y + ascent).round(), expected, "y_cmd {y} + ascent {ascent}");
    assert!(expected < top + m.ascent.round(), "seated above the zero-floor baseline");
    assert!(y < top, "negative leading seats above the line top");
    assert!((ascent - m.ascent).abs() < 0.01);
}

/// An explicit line-height seats the run on the PRIMARY face: "🔒 x" at
/// 16px Arial in a 20px line ships Arial's ascent (~14.5), not the emoji
/// face's 20 — Chrome's baseline is top + 1 + 15 = 16 there. Under
/// `normal` the united metrics still win (n40: "☕ coffee" is a 26px line
/// seated 20 down).
#[test]
fn test_explicit_line_height_seats_on_the_primary_face() {
    let arial = measure_text_advanced("x", "Arial", 16.0, rustkit_css::FontWeight(400), rustkit_css::FontStyle::Normal);
    let united = measure_text_advanced("🔒 x", "Arial", 16.0, rustkit_css::FontWeight(400), rustkit_css::FontStyle::Normal);
    if arial.ascent <= 0.0 || united.ascent <= arial.ascent + 1.0 {
        return; // no emoji fallback face on this machine
    }
    let (top, y, ascent) = seat_probe("Arial", 16.0, rustkit_css::LineHeight::Px(20.0), "🔒 x");
    assert!((ascent - arial.ascent).abs() < 0.01, "explicit line-height: primary ascent {ascent} vs {}", arial.ascent);
    let expected = top + blink_baseline_offset(20.0, arial.ascent, arial.descent);
    assert_eq!((y + ascent).round(), expected, "y_cmd {y} + primary ascent {ascent}");

    let (_, _, ascent_normal) = seat_probe("Arial", 16.0, rustkit_css::LineHeight::Normal, "🔒 x");
    assert!((ascent_normal - united.ascent).abs() < 0.01, "normal: united ascent {ascent_normal} vs {}", united.ascent);
}

#[test]
fn test_text_overflow_ellipsis_cuts_overflowing_run_inside_content_edge() {
    let root = ellipsis_tree(
        100.0,
        rustkit_css::TextOverflow::Ellipsis,
        rustkit_css::Overflow::Hidden,
        false,
    );
    let texts = text_commands(&DisplayList::build(&root));
    assert_eq!(texts.len(), 1, "one run paints: {texts:?}");
    let (text, x, advances) = &texts[0];
    assert!(
        text.ends_with('\u{2026}'),
        "run must end in U+2026, got {text:?}"
    );
    assert!(
        text.chars().count() > 3 && text.chars().count() < ELLIPSIS_TEXT.chars().count(),
        "some but not all characters survive the cut: {text:?}"
    );
    let advances = advances.as_ref().expect("cut run carries advances");
    assert_eq!(
        advances.len(),
        text.chars().count(),
        "one advance per char incl. the ellipsis"
    );
    let width: f32 = advances.iter().sum();
    assert!(
        *x + width <= 10.0 + 100.0 + 0.01,
        "ink (x={x}, w={width}) must end inside the content edge 110"
    );
    // The cut is tight: the next original character would not have fit.
    let full =
        shape_line_advances(ELLIPSIS_TEXT, &root.children[0].style, 16.0).expect("shape");
    let kept = text.chars().count() - 1;
    let next_width: f32 = full[..kept + 1].iter().sum::<f32>() + advances[kept];
    assert!(
        *x + next_width > 110.0,
        "keeping one more char ({}) would still have fit: {next_width}",
        kept + 1
    );
}

#[test]
fn test_text_overflow_ellipsis_leaves_a_fitting_run_alone() {
    let root = ellipsis_tree(
        1000.0,
        rustkit_css::TextOverflow::Ellipsis,
        rustkit_css::Overflow::Hidden,
        false,
    );
    let texts = text_commands(&DisplayList::build(&root));
    assert_eq!(texts.len(), 1);
    assert_eq!(
        texts[0].0, ELLIPSIS_TEXT,
        "a run that fits is painted whole"
    );
}

#[test]
fn test_text_overflow_needs_overflow_other_than_visible() {
    // §5.1: applies to block containers with overflow other than
    // visible. `text-overflow: ellipsis` alone does nothing.
    let root = ellipsis_tree(
        100.0,
        rustkit_css::TextOverflow::Ellipsis,
        rustkit_css::Overflow::Visible,
        false,
    );
    let texts = text_commands(&DisplayList::build(&root));
    assert_eq!(texts[0].0, ELLIPSIS_TEXT, "overflow: visible — no ellipsis");
}

#[test]
fn test_text_overflow_clip_is_the_initial_value_and_cuts_nothing() {
    let root = ellipsis_tree(
        100.0,
        rustkit_css::TextOverflow::Clip,
        rustkit_css::Overflow::Hidden,
        false,
    );
    let texts = text_commands(&DisplayList::build(&root));
    assert_eq!(
        texts[0].0, ELLIPSIS_TEXT,
        "text-overflow: clip — the clip alone applies"
    );
    assert_eq!(
        rustkit_css::TextOverflow::default(),
        rustkit_css::TextOverflow::Clip
    );
}

#[test]
fn test_text_overflow_scope_reaches_through_inline_boxes() {
    // The block owns its line boxes; a `<span>` inside it paints its
    // text under the block's ellipsis.
    let root = ellipsis_tree(
        100.0,
        rustkit_css::TextOverflow::Ellipsis,
        rustkit_css::Overflow::Hidden,
        true,
    );
    let texts = text_commands(&DisplayList::build(&root));
    assert_eq!(texts.len(), 1);
    assert!(
        texts[0].0.ends_with('\u{2026}'),
        "inline child is cut: {:?}",
        texts[0].0
    );
}

#[test]
fn test_text_overflow_does_not_leak_into_a_nested_block_container() {
    // A nested block container establishes its own line boxes and has
    // its own (initial: clip) text-overflow.
    let mut root = ellipsis_tree(
        100.0,
        rustkit_css::TextOverflow::Ellipsis,
        rustkit_css::Overflow::Hidden,
        false,
    );
    let text = root.children[0].children.pop().expect("text child");
    let mut inner = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    inner.dimensions.content = Rect::new(10.0, 10.0, 100.0, 20.0);
    inner.children.push(text);
    root.children[0].children.push(inner);

    let texts = text_commands(&DisplayList::build(&root));
    assert_eq!(texts.len(), 1);
    assert_eq!(
        texts[0].0, ELLIPSIS_TEXT,
        "nested block container: no ellipsis from the outer one"
    );
}

#[test]
fn test_text_overflow_hides_a_later_run_behind_the_ellipsis() {
    // Two runs on one line: the first is cut and carries the ellipsis;
    // the second follows it in inline order and must not paint over it —
    // wherever layout put it. `x = 300` is the honest position; `x = 60`
    // is the engine-real one (the first run's laid-out width is clamped
    // to the 100px container, so its sibling starts short of the edge,
    // and short of the ellipsis).
    for second_x in [300.0_f32, 60.0] {
        let mut root = ellipsis_tree(
            100.0,
            rustkit_css::TextOverflow::Ellipsis,
            rustkit_css::Overflow::Hidden,
            false,
        );
        let mut second = LayoutBox::new(
            BoxType::Text("tail".to_string()),
            root.children[0].children[0].style.clone(),
        );
        second.dimensions.content = Rect::new(second_x, 10.0, 30.0, 20.0);
        root.children[0].children.push(second);

        let texts = text_commands(&DisplayList::build(&root));
        assert_eq!(
            texts.len(),
            1,
            "the second run (x={second_x}) is behind the ellipsis: {texts:?}"
        );
        assert!(texts[0].0.ends_with('\u{2026}'));
    }

    // Control: the same second run on ANOTHER line paints (it fits).
    let mut root = ellipsis_tree(
        100.0,
        rustkit_css::TextOverflow::Ellipsis,
        rustkit_css::Overflow::Hidden,
        false,
    );
    let mut second = LayoutBox::new(
        BoxType::Text("tail".to_string()),
        root.children[0].children[0].style.clone(),
    );
    second.dimensions.content = Rect::new(10.0, 30.0, 30.0, 20.0);
    root.children[0].children.push(second);
    let texts = text_commands(&DisplayList::build(&root));
    assert_eq!(
        texts.len(),
        2,
        "a run on the next line is its own line: {texts:?}"
    );
    assert_eq!(texts[1].0, "tail");
}

// ==================== Overflow rounded clip ====================
//
// image-gallery's shape, which Gate B reported 17 times on 2026-08-08 as
// `missing_clip`: `.gallery-item { border-radius: 12px; overflow: hidden }`
// wrapping a child that fills it exactly and paints its own background.
// The child's paint has to be cut at the parent's arc.

fn rounded_overflow_parent(radius_px: f32, hidden: bool) -> LayoutBox {
    let mut style = ComputedStyle::new();
    style.border_top_left_radius = rustkit_css::CornerRadius::circular(Length::Px(radius_px));
    style.border_top_right_radius = rustkit_css::CornerRadius::circular(Length::Px(radius_px));
    style.border_bottom_right_radius =
        rustkit_css::CornerRadius::circular(Length::Px(radius_px));
    style.border_bottom_left_radius =
        rustkit_css::CornerRadius::circular(Length::Px(radius_px));
    if hidden {
        style.overflow_x = rustkit_css::Overflow::Hidden;
        style.overflow_y = rustkit_css::Overflow::Hidden;
    }

    let mut child_style = ComputedStyle::new();
    child_style.background_color = Color {
        r: 102,
        g: 126,
        b: 234,
        a: 1.0,
    };
    let mut child = LayoutBox::new(BoxType::Block, child_style);
    child.dimensions.content = Rect::new(0.0, 0.0, 227.0, 180.0);

    let mut parent = LayoutBox::new(BoxType::Block, style);
    parent.dimensions.content = Rect::new(0.0, 0.0, 227.0, 180.0);
    parent.children.push(child);
    parent
}

fn rounded_clip(list: &DisplayList) -> Option<(Rect, BorderRadius)> {
    list.commands.iter().find_map(|c| match c {
        DisplayCommand::PushClipRounded { rect, radius } => Some((*rect, *radius)),
        _ => None,
    })
}

#[test]
fn a_bordered_box_under_a_radius_paints_one_rounded_border() {
    let mut b = rounded_overflow_parent(12.0, false);
    b.children.clear();
    b.dimensions.border = EdgeSizes {
        top: 5.0,
        right: 5.0,
        bottom: 5.0,
        left: 5.0,
    };
    b.style.border_top_color = Color::BLACK;
    let list = DisplayList::build(&under_root(b));
    let rounded: Vec<_> = list
        .commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::RoundedBorder { rect, widths, colors, radius } => {
                Some((*rect, *widths, *colors, *radius))
            }
            _ => None,
        })
        .collect();
    assert_eq!(rounded.len(), 1, "one rounded border, not four square strips");
    let (rect, widths, colors, radius) = rounded[0];
    assert_eq!(rect.width, 237.0, "the border box");
    assert_eq!(widths, [5.0; 4]);
    assert_eq!(colors[0], Color::BLACK);
    assert_eq!(radius.bottom_left, CornerRadius::circular(12.0));
    assert!(
        !list.commands.iter().any(|c| matches!(c, DisplayCommand::SolidColor(col, _) if *col == Color::BLACK)),
        "the square strips must not also paint"
    );

    // Square corners keep the strip path.
    let mut sq = rounded_overflow_parent(0.0, false);
    sq.children.clear();
    sq.dimensions.border.top = 5.0;
    let list = DisplayList::build(&under_root(sq));
    assert!(!list
        .commands
        .iter()
        .any(|c| matches!(c, DisplayCommand::RoundedBorder { .. })));
}

#[test]
fn a_rounded_dashed_border_keeps_its_dashes() {
    // #217 x #227 seam: the ring command has no dash pattern, so a
    // dashed side under a radius stays on the per-side (dashed) path.
    let mut b = rounded_overflow_parent(12.0, false);
    b.children.clear();
    b.dimensions.border = EdgeSizes { top: 5.0, right: 5.0, bottom: 5.0, left: 5.0 };
    b.style.border_top_style = rustkit_css::BorderStyle::Dashed;
    let list = DisplayList::build(&under_root(b));
    assert!(
        !list.commands.iter().any(|c| matches!(c, DisplayCommand::RoundedBorder { .. })),
        "a dashed side must not collapse into a solid rounded ring"
    );
}

#[test]
fn overflow_hidden_under_a_radius_pushes_a_rounded_clip_around_its_children() {
    let list = DisplayList::build(&under_root(rounded_overflow_parent(12.0, true)));
    let (rect, radius) = rounded_clip(&list).expect(
        "a rounded box that clips its overflow must push a rounded clip for its children",
    );
    assert_eq!(radius.top_left, CornerRadius::circular(12.0));
    assert_eq!(rect.width, 227.0);

    let push = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::PushClipRounded { .. }))
        .unwrap();
    let child_bg = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::SolidColor(color, _) if color.b == 234))
        .expect("the child's background must be in the list");
    let pop = list
        .commands
        .iter()
        .rposition(|c| matches!(c, DisplayCommand::PopClip))
        .expect("the clip must be popped");
    assert!(
        push < child_bg && child_bg < pop,
        "the child must paint INSIDE the clip, got push={push} child={child_bg} pop={pop}"
    );
}

#[test]
fn positioned_children_are_inside_the_clip_too() {
    // `overflow` clips EVERY descendant it contains, not just the in-flow
    // ones, so the pop belongs after the positioned pass. image-gallery's
    // `.image-overlay` is `position: absolute` inside a `position: relative`
    // item and sits on its bottom corners — pop it early and the overlay
    // paints square into exactly the notches this change exists to clear.
    // (A STATIC clipper is a different case: see the escape tests below.)
    let mut parent = rounded_overflow_parent(12.0, true);
    parent.position = Position::Relative;
    let mut overlay_style = ComputedStyle::new();
    overlay_style.background_color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0.7,
    };
    let mut overlay = LayoutBox::new(BoxType::Block, overlay_style);
    overlay.position = Position::Absolute;
    overlay.dimensions.content = Rect::new(0.0, 120.0, 227.0, 60.0);
    parent.children.push(overlay);

    let list = DisplayList::build(&under_root(parent));
    let push = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::PushClipRounded { .. }))
        .expect("must push a clip");
    let overlay_bg = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::SolidColor(color, _) if color.a == 0.7))
        .expect("the positioned overlay's background must be in the list");
    let pop = list
        .commands
        .iter()
        .rposition(|c| matches!(c, DisplayCommand::PopClip))
        .expect("the clip must be popped");
    assert!(
        push < overlay_bg && overlay_bg < pop,
        "a positioned child must paint inside the clip, got push={push} overlay={overlay_bg} pop={pop}"
    );
}

#[test]
fn overflow_visible_pushes_no_clip_however_round_the_box_is() {
    // A radius alone does not clip descendants — `overflow: visible` lets a
    // child paint past the arc, and Chrome agrees.
    let list = DisplayList::build(&rounded_overflow_parent(12.0, false));
    assert!(
        rounded_clip(&list).is_none(),
        "overflow: visible must not clip children"
    );
}

/// Wrap `inner` in a root box so the unit under test is not itself the
/// root (the root's overflow propagates to the viewport and never clips).
fn under_root(inner: LayoutBox) -> LayoutBox {
    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.dimensions.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    root.children.push(inner);
    root
}

fn square_clip(list: &DisplayList) -> Option<Rect> {
    list.commands.iter().find_map(|c| match c {
        DisplayCommand::PushClip(rect) => Some(*rect),
        _ => None,
    })
}

#[test]
fn overflow_hidden_with_square_corners_pushes_a_square_clip_around_its_children() {
    // The square half of overflow clipping (n35): `overflow: hidden` on a
    // box with no radius clips its descendants to its padding box. WPT
    // overflow-wrap-anywhere-002/003 are the exact-match probes — a
    // `height: 1em; overflow: hidden` div whose second line must not paint.
    let list = DisplayList::build(&under_root(rounded_overflow_parent(0.0, true)));
    assert!(
        rounded_clip(&list).is_none(),
        "no radius means no rounded clip"
    );
    let rect = square_clip(&list).expect("a square overflow clip must be pushed");
    assert_eq!((rect.width, rect.height), (227.0, 180.0));

    let push = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::PushClip(_)))
        .unwrap();
    let child_bg = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::SolidColor(color, _) if color.b == 234))
        .expect("the child's background must be in the list");
    let pop = list
        .commands
        .iter()
        .rposition(|c| matches!(c, DisplayCommand::PopClip))
        .expect("the clip must be popped");
    assert!(
        push < child_bg && child_bg < pop,
        "the child must paint INSIDE the clip, got push={push} child={child_bg} pop={pop}"
    );
}

#[test]
fn the_root_never_clips_its_overflow_propagates_to_the_viewport() {
    let list = DisplayList::build(&rounded_overflow_parent(0.0, true));
    assert!(
        square_clip(&list).is_none() && rounded_clip(&list).is_none(),
        "the root box's overflow belongs to the viewport, not to a clip"
    );
}

#[test]
fn body_does_not_clip_while_the_root_overflow_is_visible() {
    // CSS 2.1 §11.1.1: when the root's overflow is visible, body's
    // propagates to the viewport instead — `body { overflow: hidden }`
    // must not cut the page at body's padding box.
    let mut body = rounded_overflow_parent(0.0, true);
    body.identity = Some(std::sync::Arc::new(ElementIdentity {
        element_id: 1,
        tag: "body".to_string(),
        selector: "body".to_string(),
    }));
    let list = DisplayList::build(&under_root(body));
    assert!(
        square_clip(&list).is_none(),
        "body's overflow propagates to the viewport when the root's is visible"
    );

    // But with the root's overflow non-visible, body keeps its own.
    let mut body = rounded_overflow_parent(0.0, true);
    body.identity = Some(std::sync::Arc::new(ElementIdentity {
        element_id: 1,
        tag: "body".to_string(),
        selector: "body".to_string(),
    }));
    let mut root = under_root(body);
    root.style.overflow_y = rustkit_css::Overflow::Auto;
    let list = DisplayList::build(&root);
    assert!(
        square_clip(&list).is_some(),
        "body clips when the root's overflow is already non-visible"
    );
}

#[test]
fn an_absolute_child_of_a_static_clipper_escapes_the_clip() {
    // css-overflow-3 §3.1: overflow clips descendants whose containing
    // block is the box or inside it. A static `overflow: hidden` wrapper is
    // NOT the containing block of an absolutely positioned child — the
    // dropdown-escapes-its-wrapper case — so that child paints outside the
    // clip, and the clip is back in force for the sibling after it.
    let mut parent = rounded_overflow_parent(0.0, true); // position: static
    let mut overlay_style = ComputedStyle::new();
    overlay_style.background_color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0.7,
    };
    let mut overlay = LayoutBox::new(BoxType::Block, overlay_style);
    overlay.position = Position::Absolute;
    overlay.dimensions.content = Rect::new(0.0, 120.0, 227.0, 60.0);
    parent.children.push(overlay);

    let mut later_style = ComputedStyle::new();
    later_style.background_color = Color {
        r: 9,
        g: 9,
        b: 9,
        a: 1.0,
    };
    let mut later = LayoutBox::new(BoxType::Block, later_style);
    later.float = Float::Left; // paints in the positioned pass, after the overlay
    later.dimensions.content = Rect::new(0.0, 0.0, 10.0, 10.0);
    parent.children.push(later);

    let list = DisplayList::build(&under_root(parent));
    let cmds = &list.commands;
    let overlay_bg = cmds
        .iter()
        .position(|c| matches!(c, DisplayCommand::SolidColor(color, _) if color.a == 0.7))
        .expect("the overlay's background must be in the list");
    let later_bg = cmds
        .iter()
        .position(|c| matches!(c, DisplayCommand::SolidColor(color, _) if color.r == 9))
        .expect("the later sibling's background must be in the list");

    // Clip depth at a command index: pushes minus pops before it.
    let depth_at = |i: usize| {
        cmds[..i].iter().fold(0i32, |d, c| match c {
            DisplayCommand::PushClip(_) | DisplayCommand::PushClipRounded { .. } => d + 1,
            DisplayCommand::PopClip => d - 1,
            _ => d,
        })
    };
    assert_eq!(
        depth_at(overlay_bg),
        0,
        "the absolute child must paint with the static clip popped"
    );
    assert_eq!(
        depth_at(later_bg),
        1,
        "the clip must be re-pushed for the next sibling"
    );
    assert_eq!(depth_at(cmds.len()), 0, "the list must end balanced");
}

#[test]
fn a_style_relative_clipper_is_a_containing_block_even_when_laid_out_static() {
    // The engine transfers `position: relative` onto the layout box as
    // `Position::Static` (transfer_positioning: the paint-side stacking
    // path is not ready for relative boxes). The containing-block rule
    // must read the computed style, or image-gallery's `.gallery-item {
    // position: relative; overflow: hidden }` lets its absolute overlay
    // paint square into the corner notch — measured as +74 px on the
    // campaign board the first time this lane ran.
    let mut parent = rounded_overflow_parent(12.0, true);
    parent.style.position = rustkit_css::Position::Relative; // layout position stays Static
    let mut overlay_style = ComputedStyle::new();
    overlay_style.background_color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0.7,
    };
    let mut overlay = LayoutBox::new(BoxType::Block, overlay_style);
    overlay.position = Position::Absolute;
    overlay.dimensions.content = Rect::new(0.0, 120.0, 227.0, 60.0);
    parent.children.push(overlay);

    let list = DisplayList::build(&under_root(parent));
    let cmds = &list.commands;
    let overlay_bg = cmds
        .iter()
        .position(|c| matches!(c, DisplayCommand::SolidColor(color, _) if color.a == 0.7))
        .unwrap();
    let depth = cmds[..overlay_bg].iter().fold(0i32, |d, c| match c {
        DisplayCommand::PushClip(_) | DisplayCommand::PushClipRounded { .. } => d + 1,
        DisplayCommand::PopClip => d - 1,
        _ => d,
    });
    assert_eq!(
        depth, 1,
        "a style-relative clipper clips its absolute children"
    );
}

#[test]
fn an_absolute_child_of_a_positioned_clipper_stays_inside_the_clip() {
    // The mirror image: a positioned clipper IS the containing block.
    let mut parent = rounded_overflow_parent(0.0, true);
    parent.position = Position::Relative;
    let mut overlay_style = ComputedStyle::new();
    overlay_style.background_color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0.7,
    };
    let mut overlay = LayoutBox::new(BoxType::Block, overlay_style);
    overlay.position = Position::Absolute;
    overlay.dimensions.content = Rect::new(0.0, 120.0, 227.0, 60.0);
    parent.children.push(overlay);

    let list = DisplayList::build(&under_root(parent));
    let cmds = &list.commands;
    let overlay_bg = cmds
        .iter()
        .position(|c| matches!(c, DisplayCommand::SolidColor(color, _) if color.a == 0.7))
        .unwrap();
    let depth = cmds[..overlay_bg].iter().fold(0i32, |d, c| match c {
        DisplayCommand::PushClip(_) | DisplayCommand::PushClipRounded { .. } => d + 1,
        DisplayCommand::PopClip => d - 1,
        _ => d,
    });
    assert_eq!(depth, 1, "a positioned clipper clips its absolute children");
}

#[test]
fn the_overflow_clip_is_the_padding_box_with_the_radius_shrunk_by_the_border() {
    // Overflow clips to the PADDING box. Clipping at the border box would
    // leave a child's paint sitting on top of the border it should be
    // behind, and the arc would be the outer one, a border-width off.
    let mut parent = rounded_overflow_parent(12.0, true);
    parent.dimensions.border = EdgeSizes {
        top: 4.0,
        right: 4.0,
        bottom: 4.0,
        left: 4.0,
    };
    let border_box = parent.dimensions.border_box();

    let list = DisplayList::build(&under_root(parent));
    let (rect, radius) = rounded_clip(&list).expect("must still clip");
    assert_eq!(rect.x, border_box.x + 4.0);
    assert_eq!(rect.width, border_box.width - 8.0);
    assert_eq!(
        radius.top_left,
        CornerRadius::circular(8.0),
        "12px radius inside a 4px border is 8px"
    );
}

#[test]
fn unequal_borders_give_the_overflow_clip_an_elliptical_radius() {
    // CSS Backgrounds 3 §5.2: the padding edge's horizontal radius is the
    // outer one less the vertical border beside it, and its vertical
    // radius the outer one less the horizontal border. One scalar per
    // corner could only take the thicker border off both.
    let mut parent = rounded_overflow_parent(12.0, true);
    parent.dimensions.border = EdgeSizes {
        top: 10.0,
        right: 2.0,
        bottom: 14.0,
        left: 4.0,
    };

    let list = DisplayList::build(&under_root(parent));
    let (_, radius) = rounded_clip(&list).expect("must still clip");
    assert_eq!(radius.top_left, CornerRadius { h: 8.0, v: 2.0 });
    assert_eq!(radius.top_right, CornerRadius { h: 10.0, v: 2.0 });
    assert_eq!(
        radius.bottom_right,
        CornerRadius::default(),
        "a 14px border swallows the 12px vertical radius: that corner is square"
    );
    assert_eq!(radius.bottom_left, CornerRadius::default());
}

/// CSS Backgrounds 3 §6.1.1: a shadow's corner radius is the box's plus
/// the spread, less for a radius smaller than the spread, and a square
/// corner stays square.
#[test]
fn a_shadows_corner_radius_grows_with_the_spread() {
    let corner = CornerRadius { h: 20.0, v: 10.0 };
    assert_eq!(corner.spread(6.0), CornerRadius { h: 26.0, v: 16.0 });
    assert_eq!(corner.spread(0.0), corner);
    assert_eq!(CornerRadius::default().spread(6.0), CornerRadius::default());

    // r = 2 under a 10px spread: 2 + 10 * (1 + (0.2 - 1)^3) = 6.88.
    let small = CornerRadius::circular(2.0).spread(10.0);
    assert!((small.h - 6.88).abs() < 1e-4 && (small.v - 6.88).abs() < 1e-4, "{small:?}");

    // A negative spread shrinks the curve, and squares it at zero.
    assert_eq!(corner.spread(-4.0), CornerRadius { h: 16.0, v: 6.0 });
    assert_eq!(corner.spread(-10.0), CornerRadius::default());

    let all = BorderRadius::uniform(8.0).spread(4.0);
    assert_eq!(all, BorderRadius::uniform(12.0));
}

#[test]
fn fitting_scales_every_radius_by_one_factor() {
    // §5.5. 200x400: the top side holds 150 + 150, so f = 200/300.
    let fitted = BorderRadius {
        top_left: CornerRadius::circular(150.0),
        top_right: CornerRadius::circular(150.0),
        bottom_right: CornerRadius { h: 30.0, v: 15.0 },
        bottom_left: CornerRadius::default(),
    }
    .fitted(200.0, 400.0);
    assert_eq!(fitted.top_left, CornerRadius::circular(100.0));
    assert_eq!(fitted.bottom_right, CornerRadius { h: 20.0, v: 10.0 });
    assert_eq!(fitted.bottom_left, CornerRadius::default());

    // Nothing overlaps: unchanged, even with a radius past half the box.
    let lone = BorderRadius {
        top_left: CornerRadius { h: 180.0, v: 90.0 },
        ..BorderRadius::default()
    };
    assert_eq!(lone.fitted(200.0, 100.0), lone);

    // The vertical sides count too. 200x100: the right side holds
    // 150 + 15 and is the tightest, f = 100/165.
    let fitted = BorderRadius {
        top_left: CornerRadius::circular(150.0),
        top_right: CornerRadius::circular(150.0),
        bottom_right: CornerRadius { h: 30.0, v: 15.0 },
        bottom_left: CornerRadius::default(),
    }
    .fitted(200.0, 100.0);
    assert!((fitted.top_right.v - 150.0 * 100.0 / 165.0).abs() < 1e-3);
    assert!((fitted.top_right.v + fitted.bottom_right.v - 100.0).abs() < 1e-3);

    // Four equal circular radii: exactly half the shorter side, as
    // before, whatever the radius and the side are.
    assert_eq!(
        BorderRadius::uniform(9999.0).fitted(200.0, 100.0),
        BorderRadius::uniform(50.0)
    );
    for (r, w, h) in [
        (9999.0_f32, 311.59375_f32, 37.59375_f32),
        (1e6, 73.3, 1280.7),
        (24.0, 40.1, 31.9),
    ] {
        assert_eq!(
            BorderRadius::uniform(r).fitted(w, h),
            BorderRadius::uniform(w.min(h) / 2.0),
            "uniform {r} on {w}x{h}"
        );
    }

    // One zero axis makes the corner square, so it takes no room.
    let half_zero = BorderRadius {
        top_left: CornerRadius { h: 500.0, v: 0.0 },
        top_right: CornerRadius::circular(40.0),
        ..BorderRadius::default()
    };
    let fitted = half_zero.fitted(200.0, 100.0);
    assert_eq!(fitted.top_left, CornerRadius::default());
    assert_eq!(fitted.top_right, CornerRadius::circular(40.0));
    assert!(BorderRadius {
        top_left: CornerRadius { h: 5.0, v: 0.0 },
        ..BorderRadius::default()
    }
    .is_zero());
}

#[test]
fn a_radius_swallowed_entirely_by_its_border_is_a_square_clip() {
    // Inner radius floors at zero rather than going negative, and a clip
    // with no rounding left is a square clip at the padding box — the
    // border has eaten the arc, so there is nothing round left to clip to.
    let mut parent = rounded_overflow_parent(4.0, true);
    parent.dimensions.border = EdgeSizes {
        top: 6.0,
        right: 6.0,
        bottom: 6.0,
        left: 6.0,
    };

    let list = DisplayList::build(&under_root(parent));
    assert!(
        rounded_clip(&list).is_none(),
        "no rounding survives a thicker border"
    );
    let rect = square_clip(&list).expect("the padding box still clips, square");
    assert_eq!(
        rect.width, 227.0,
        "the padding box is the content box here (no padding)"
    );
}

#[test]
fn the_box_own_background_is_not_inside_its_own_overflow_clip() {
    // The background already rounds itself (RoundedRect / the gradient's
    // own border_radius). Clipping it again would double the antialiasing
    // at every corner and darken the arc by a visible amount.
    //
    // The parent needs its OWN background for this to test anything. An
    // earlier version asserted inside `if let Some(own_bg)` on a fixture
    // with no background, so the assertion never ran and moving the
    // content emission inside the clip left it green.
    let mut parent = rounded_overflow_parent(12.0, true);
    parent.style.background_color = Color {
        r: 45,
        g: 45,
        b: 68,
        a: 1.0,
    };

    let list = DisplayList::build(&under_root(parent));
    let push = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::PushClipRounded { .. }))
        .expect("must push a clip");
    let own_bg = list
        .commands
        .iter()
        .position(|c| matches!(c, DisplayCommand::RoundedRect { .. }))
        .expect("the parent's own rounded background must be in the list");
    assert!(
        own_bg < push,
        "the box's own background paints before its clip, got bg={own_bg} push={push}"
    );
}

#[test]
fn test_rect() {
    let r = Rect::new(10.0, 20.0, 100.0, 50.0);
    assert_eq!(r.right(), 110.0);
    assert_eq!(r.bottom(), 70.0);
    assert!(r.contains(50.0, 30.0));
    assert!(!r.contains(0.0, 0.0));
}

#[test]
fn a_text_measurement_is_shaped_once_not_once_per_call() {
    // Intrinsic sizing re-measures the same word once per asking
    // ancestor. 200 identical measurements must shape once, and give
    // the uncached answer every time.
    let measure = |letter_spacing: f32| {
        measure_text_with_spacing(
            "shaped once per page",
            "Helvetica, sans-serif",
            17.0,
            rustkit_css::FontWeight(700),
            rustkit_css::FontStyle::Normal,
            letter_spacing,
            0.0,
        )
        .width
    };
    let uncached = shape_text_metrics(
        "shaped once per page",
        "Helvetica, sans-serif",
        17.0,
        rustkit_css::FontWeight(700),
        rustkit_css::FontStyle::Normal,
        0.0,
        0.0,
    )
    .width;
    let before = TEXT_SHAPES.with(std::cell::Cell::get);
    let widths: Vec<f32> = (0..200).map(|_| measure(0.0)).collect();
    // 1 shape; 2 if another test's web-font install bumps the
    // generation mid-loop.
    let shaped = TEXT_SHAPES.with(std::cell::Cell::get) - before;
    assert!(
        shaped <= 2,
        "{shaped} shapes for 200 identical measurements"
    );
    assert!(uncached > 0.0);
    assert!(
        widths.iter().all(|w| *w == uncached),
        "{} vs {uncached}",
        widths[0]
    );
    // Every argument is part of the key: spacing is not served from the
    // unspaced entry.
    assert!(measure(2.0) > uncached + 30.0);
}

#[cfg(target_os = "macos")]
#[test]
fn a_new_web_font_set_invalidates_text_measurements() {
    // The same family name can measure differently once the document's
    // @font-face set changes, so the memo must not outlive it.
    let measure = || {
        measure_text_with_spacing(
            "x",
            "Helvetica",
            16.0,
            rustkit_css::FontWeight(400),
            rustkit_css::FontStyle::Normal,
            0.0,
            0.0,
        )
    };
    // Other tests install web-font sets on their own threads, and the
    // generation is process-wide: only judge a hit when it held still.
    let mut judged = false;
    for _ in 0..20 {
        let generation = rustkit_text::webfonts::generation();
        measure();
        let before = TEXT_SHAPES.with(std::cell::Cell::get);
        measure();
        if rustkit_text::webfonts::generation() == generation {
            assert_eq!(
                TEXT_SHAPES.with(std::cell::Cell::get),
                before,
                "second measure is a hit"
            );
            judged = true;
            break;
        }
    }
    assert!(judged, "the web-font generation never held still");
    let before = TEXT_SHAPES.with(std::cell::Cell::get);
    rustkit_text::webfonts::install(
        "text-measure-memo-test",
        &[rustkit_text::webfonts::WebFontFace {
            family: "TextMeasureMemoTestFace".into(),
            weight: 400,
            italic: false,
            data: std::sync::Arc::new(vec![0u8; 64]),
            unicode_range: Vec::new(),
        }],
    );
    measure();
    assert!(
        TEXT_SHAPES.with(std::cell::Cell::get) > before,
        "re-shaped after the set changed"
    );
}

#[test]
fn test_advance_contract_letter_spacing_sum() {
    // GradientText advance-carry merge gate: with non-zero
    // letter-spacing, the shared helper's advances must sum to the
    // spaced measure within 0.5px (one test covers BOTH command types
    // at the contract root — GradientText uses the same helper).
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(16.0);
    style.letter_spacing = Length::Px(2.0);
    let text = "Spaced advance parity";
    let advances =
        shape_line_advances(text, &style, 16.0).expect("plain Latin text must shape");
    let measured = measure_text_with_spacing(
        text,
        &style.font_family,
        16.0,
        style.font_weight,
        style.font_style,
        2.0,
        0.0,
    )
    .width;
    let sum: f32 = advances.iter().sum();
    assert!(
        (sum - measured).abs() < 0.5,
        "spaced advance sum {sum} != spaced measure {measured}"
    );
}

#[test]
fn test_advance_contract_sum_matches_measure() {
    // ADVANCE CONTRACT (text-stack unification): the per-char advances
    // shipped to paint must sum to the same width layout measured —
    // within 0.5px — or centering math and painted ink diverge again.
    let mut style = ComputedStyle::new();
    style.font_size = Length::Px(16.0);
    let text = "The quick brown fox jumps over 42 lazy dogs.";
    let advances = shape_line_advances(text, &style, 16.0)
        .expect("plain Latin text must shape to per-char advances");
    assert_eq!(advances.len(), text.chars().count());
    let measured = measure_text_advanced(
        text,
        &style.font_family,
        16.0,
        style.font_weight,
        style.font_style,
    )
    .width;
    let sum: f32 = advances.iter().sum();
    assert!(
        (sum - measured).abs() < 0.5,
        "advance sum {sum} != measured width {measured}"
    );
}

#[test]
fn test_fixed_positions_against_viewport_not_flow() {
    // CSS2 §10.1 regression (R1 / viewport-probe, 2026-07-10): a fixed
    // element with right:0; bottom:0 must anchor to the VIEWPORT, not
    // the block that laid it out — bottom used to resolve against the
    // root's flow height, painting a 600px-viewport footer at y=280.
    let mut style = ComputedStyle::new();
    style.width = Length::Px(40.0);
    style.height = Length::Px(40.0);
    let mut fixed = LayoutBox::new(BoxType::Block, style);
    fixed.position = Position::Fixed;
    fixed.offsets.right = Some(0.0);
    fixed.offsets.bottom = Some(0.0);

    let mut root = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    root.children.push(fixed);
    root.set_viewport(800.0, 600.0);

    // Lay out against a "flow" containing block much shorter than the
    // viewport — the old bug anchored bottom against this.
    let containing = Dimensions {
        content: Rect::new(0.0, 0.0, 800.0, 320.0),
        ..Default::default()
    };
    root.layout(&containing);

    let f = &root.children[0].dimensions.content;
    assert!(
        (f.x - 760.0).abs() < 0.5 && (f.y - 560.0).abs() < 0.5,
        "fixed right:0;bottom:0 must land at (760,560) in an 800x600 viewport, got ({}, {})",
        f.x,
        f.y
    );
}

#[test]
fn test_dimensions_boxes() {
    let d = Dimensions {
        content: Rect::new(20.0, 20.0, 100.0, 50.0),
        padding: EdgeSizes {
            top: 5.0,
            right: 5.0,
            bottom: 5.0,
            left: 5.0,
        },
        border: EdgeSizes {
            top: 1.0,
            right: 1.0,
            bottom: 1.0,
            left: 1.0,
        },
        margin: EdgeSizes {
            top: 10.0,
            right: 10.0,
            bottom: 10.0,
            left: 10.0,
        },
        scrollbar: EdgeSizes::default(),
    };

    let pb = d.padding_box();
    assert_eq!(pb.width, 110.0);
    assert_eq!(pb.height, 60.0);

    let bb = d.border_box();
    assert_eq!(bb.width, 112.0);
    assert_eq!(bb.height, 62.0);

    let mb = d.margin_box();
    assert_eq!(mb.width, 132.0);
    assert_eq!(mb.height, 82.0);
}

#[test]
fn snapshot_identity_is_shared_until_renumbered() {
    let mut original = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    original.set_identity(ElementIdentity { element_id: 8, tag: "div".into(), selector: "body > div".into() });
    let mut snapshot = original.clone();
    snapshot.renumber(8);
    assert!(std::ptr::eq(snapshot.identity().unwrap(), original.identity().unwrap()));
    snapshot.renumber(12);
    assert_eq!(original.identity().unwrap().element_id, 8);
    assert_eq!(snapshot.identity().unwrap().element_id, 12);
    assert_eq!(snapshot.element_id(), Some(12));
}

#[test]
fn cloning_a_tree_shares_styles_until_a_box_is_edited() {
    let mut original = LayoutBox::new(BoxType::Block, ComputedStyle::new());
    original.children.push(LayoutBox::new(BoxType::Block, ComputedStyle::new()));
    let mut copy = original.clone();
    assert!(std::ptr::eq(&*original.children[0].style, &*copy.children[0].style));
    copy.children[0].style.width = Length::Px(80.0);
    assert_ne!(original.children[0].style.width, copy.children[0].style.width);
    assert!(std::ptr::eq(&*original.style, &*copy.style));
}

#[test]
fn test_layout_box_creation() {
    let style = ComputedStyle::new();
    let layout_box = LayoutBox::new(BoxType::Block, style);
    assert!(matches!(layout_box.box_type, BoxType::Block));
    assert_eq!(layout_box.position, Position::Static);
    assert_eq!(layout_box.float, Float::None);
}

#[test]
fn test_layout_box_with_position() {
    let style = ComputedStyle::new();
    let layout_box = LayoutBox::with_position(BoxType::Block, style, Position::Relative);
    assert_eq!(layout_box.position, Position::Relative);
    assert!(layout_box.stacking_context.is_some());
}

#[test]
fn test_layout_box_with_float() {
    let style = ComputedStyle::new();
    let layout_box = LayoutBox::with_float(BoxType::Block, style, Float::Left);
    assert_eq!(layout_box.float, Float::Left);
}

