use crate::{
    list_box_row_height, measure_text_advanced, normal_line_height, used_font_line_height, BoxType,
    Dimensions, EdgeSizes, FormControlType, LayoutBox, Position,
};
use rustkit_css::{BorderStyle, BoxSizing, ComputedStyle, Length};

/// The CONTENT height a non-`auto` `aspect-ratio` implies for a box whose
/// block size is `auto`, given its resolved content width. `None` when the box
/// has no usable ratio or no inline size to derive from.
///
/// css-sizing-4 §4: the ratio applies to the box named by `box-sizing`, not
/// always to the content box. Measured against Chrome 141, a 400px-wide box
/// with `padding: 20px` and `aspect-ratio: 2 / 1`:
///
/// | box-sizing | Chrome border box | via content box |
/// |---|---|---|
/// | `border-box`  | **200** (= 400/2)          | 220 — wrong by the padding |
/// | `content-box` | **220** (= 360/2 + 40)     | 220 — same |
///
/// So a content-box derivation is right only under `content-box`, and every
/// corpus page opens with `* { box-sizing: border-box }`.
pub(crate) fn aspect_ratio_content_height(
    style: &ComputedStyle,
    content_width: f32,
    padding_border_w: f32,
    padding_border_h: f32,
) -> Option<f32> {
    let ratio = style.aspect_ratio?;
    if !(ratio > 0.0) || !ratio.is_finite() || !(content_width > 0.0) {
        return None;
    }
    Some(if style.box_sizing == BoxSizing::BorderBox {
        (((content_width + padding_border_w) / ratio) - padding_border_h).max(0.0)
    } else {
        content_width / ratio
    })
}

/// What a `<button>` has on each side (top, right, bottom, left) when the author declared none:
/// 1 px of padding above and below and 6 px left and right, and a 2 px (outset) border. Chrome for
/// Testing 148.0.7778.216 on Linux and macOS (CB3b, CB3c): a bare 16 px Arial button is 24 x 24
/// for the label `x` (8 + 6 + 6 + 2 + 2 wide, 18 + 1 + 1 + 2 + 2 tall).
/// The key prefix of a replaced box with natural sizes and no natural ratio (CSS Images
/// 3 §4.1: a `<video>` before its metadata is 300x150 with no ratio). A missing axis takes
/// its natural size, not the other axis across a ratio: Chrome 148 lays out `<video
/// width=100>` as 100x150 (MEDIA-AVF, `docs/diagnostics/2026-11-18/media_box_cft148.json`).
pub const NO_RATIO_KEY_PREFIX: &str = "rustkit-noratio:";

/// Whether an image box's key names a replaced box with no natural ratio.
pub fn key_has_no_ratio(url: &str) -> bool {
    url.starts_with(NO_RATIO_KEY_PREFIX)
}

pub const UA_BUTTON_PADDING: [f32; 4] = [1.0, 6.0, 1.0, 6.0];
pub const UA_BUTTON_BORDER: f32 = 2.0;
/// The same, summed over both sides of an axis.
pub const UA_BUTTON_PADDING_V: f32 = 2.0;
pub const UA_BUTTON_BORDER_V: f32 = 4.0;
pub const UA_BUTTON_PADDING_H: f32 = 12.0;
pub const UA_BUTTON_BORDER_H: f32 = 4.0;

/// A button's padding and border per side (top, right, bottom, left): the author's on a side the
/// cascade flagged ([`ComputedStyle::padding_declared`], [`ComputedStyle::border_declared`], zero
/// and `none` included) and the UA's on a side nobody declared, so `padding-left: 0` alone leaves
/// the right at 6 px (CB3c).
pub(crate) fn button_box_sides(style: &ComputedStyle, font_size: f32) -> ([f32; 4], [f32; 4]) {
    let px = |l: &Length| match l {
        Length::Percent(_) | Length::Auto => 0.0,
        other => other.to_px(font_size, rustkit_css::root_font_px(), 0.0),
    };
    let author_pad = [&style.padding_top, &style.padding_right, &style.padding_bottom, &style.padding_left];
    let author_border =
        [&style.border_top_width, &style.border_right_width, &style.border_bottom_width, &style.border_left_width];
    let mut pad = UA_BUTTON_PADDING;
    let mut border = [UA_BUTTON_BORDER; 4];
    for i in 0..4 {
        if style.padding_declared[i] {
            pad[i] = px(author_pad[i]);
        }
        if style.border_declared[i] {
            border[i] = px(author_border[i]);
        }
    }
    (pad, border)
}

/// Compose a button's BORDER-box width from an advance measured out of its label: the label plus
/// the horizontal padding plus the horizontal border, each side the author's when declared and the
/// UA's otherwise ([`button_box_sides`]; CB3c, measured on Chrome for Testing 148: `x` is 24 bare,
/// 12 with `padding: 0`, 20 with `border: none`, 8 with both, 44 with `padding: 8px 16px`).
///
/// This exists as one function because a button has TWO intrinsic widths and
/// they differ only in which advance goes in — the whole label for
/// max-content, the widest word for min-content (`grid::form_control_min_content_width`).
/// Written as two copies of the composition, a later change to the padding
/// rule would land on one of them; `settings` is on the board tonight because
/// a flex container and `own_max_content_width` held two copies of one rule
/// and only one of them had been fixed.
pub(crate) fn button_border_box_width(
    style: &ComputedStyle,
    font_size: f32,
    label_advance: f32,
) -> f32 {
    let (pad, border) = button_box_sides(style, font_size);
    label_advance + pad[1] + pad[3] + border[1] + border[3]
}

/// Intrinsic BORDER-box size of a form control: the bare-control calibration,
/// or the control's content line composed with author padding/border. Block
/// flow (`layout_form_control`) and flex items (`flex::get_intrinsic_*`) both
/// size from here — the flex path carried its own older blobs (button =
/// label + 24 wide, 1.5em + 12 tall, author padding ignored), so
/// flex-positioning's `.btn { padding: 8px 16px }` row built 55.9x33 for
/// Chrome's 63.9x34 and everything below it sat a pixel high.
///
/// A `<button>`'s height is three independent parts (CB3b): the line (`line-height` when the
/// button itself declared one, else `normal`), the vertical padding and the vertical border, each
/// side the author's when declared and the UA's ([`UA_BUTTON_PADDING`], [`UA_BUTTON_BORDER`])
/// otherwise; its width is the label plus the horizontal parts ([`button_border_box_width`]).
/// Chrome for Testing 148.0.7778.216 at 16px Arial (Linux, macOS and Windows agree): bare 24 tall,
/// line-height:1 only 22, padding:0 only 22, border:none only 20, padding:0 + border:none 18, all
/// three 16, lh1 + padding:0 20, lh1 + border:none 18, padding 4px 8px 30, padding 8px 16px 38.
/// Families whose average character width Chrome does not trust: a field
/// in one is `size` advances of "0" wide, with nothing added. Matched as
/// written, against the first family of `font-family`. The list is the one
/// in Chromium's `HasValidAvgCharWidth` (core/layout/forms/
/// layout_text_control.cc), read there, not copied.
const NO_AVERAGE_WIDTH: &[&str] = &[
    "American Typewriter", "Arial Hebrew", "Chalkboard", "Cochin", "Corsiva Hebrew", "Courier", "Euphemia UCAS",
    "Geneva", "Gill Sans", "Hei", "Helvetica", "Hoefler Text", "InaiMathi", "Kai", "Lucida Grande", "Marker Felt",
    "Monaco", "Mshtakan", "New Peninim MT", "Osaka", "Raanana", "STHeiti", "Symbol", "Times", "Apple Braille",
    "Apple LiGothic", "Apple LiSung", "Apple Symbols", "AppleGothic", "AppleMyungjo", "#GungSeo", "#HeadLineA",
    "#PCMyungjo", "#PilGi",
];

/// The content width of a single-line text field `size` characters wide
/// (SET5; Chrome for Testing 148 on macOS, 15 families at 13 sizes in
/// docs/diagnostics/2026-11-12/set5_input_content_width*).
///
/// A character is as wide as the font's "x" advances (which is what the
/// font's average character width is on macOS), taken up to the next whole
/// pixel from a half. The field is `size` of them, plus the room the
/// widest character needs over an average one, where the widest is taken
/// to be as wide as the font's rounded ascent; the sum is rounded up.
///
/// When the average is not to be trusted (no family, one of
/// `NO_AVERAGE_WIDTH`, or an average over 1.7 advances of "0", as a CJK
/// font's full-width average is), a character is the advance of "0" and
/// nothing is added.
///
/// The structure (size characters plus the widest's excess, the list, the
/// 1.7 test) is Chromium's. Two details are fitted to the measurements, not
/// read: the "x" advance taken up from a half, and the font size taken
/// down to 1/64 px before measuring.
pub(crate) fn text_input_content_width(style: &ComputedStyle, font_size: f32, size: u32) -> f32 {
    // The font size on the 1/64 px grid Chrome keeps lengths in, rounded
    // down: at 13.3333px (the UA's size for a field) Courier New's "x" is
    // 8.0013 wide by the font's numbers and under 8 in Chrome, which is the
    // difference between a field of 163 and one of 164.
    let size_px = (font_size * 64.0).floor() / 64.0;
    let measure =
        |text: &str| measure_text_advanced(text, &style.font_family, size_px, style.font_weight, style.font_style);
    let family = style.font_family.split(',').next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'');
    let advance = |text: &str| measure(text).width;
    let (x, zero) = (advance("x"), advance("0"));
    let trusted =
        !family.is_empty() && !NO_AVERAGE_WIDTH.contains(&family) && x > 0.0 && !(zero > 0.0 && x > zero * 1.7);
    let size = if size == 0 { 20.0 } else { size as f32 };
    let width = if trusted {
        let character = x.max(x.round());
        let widest = measure("x").ascent.round();
        character * size + (widest - character).max(0.0)
    } else {
        zero * size
    };
    // Up to the next whole pixel; a sum a float's width over one stays.
    (width - 0.001).ceil()
}

pub(crate) fn form_control_intrinsic_size(
    style: &ComputedStyle,
    control: &FormControlType,
) -> (f32, f32) {
    let font_size = match style.font_size {
        Length::Px(px) => px,
        _ => 16.0,
    };

    // Author padding + border COMPOSE with the control's content height
    // (DIG-1, css-selectors heatmap 2026-07-11): the old blob formula
    // font_size*1.5+8 pretended to be the whole border-box, so
    // input{padding:8px; border:2px} measured 29px where Chrome builds
    // 35 (content line 15, plus 16 padding, plus 4 border) — and
    // every section below slid up by the deficit. When the author sets
    // vertical padding/border, the content line composes with them; the
    // blob stays for bare controls (UA-default look, form-controls case
    // depends on it).
    //
    // n51: the unit closure resolved px and em only, so `padding: 1rem
    // 1.5rem` — the idiom on every styled search box — read as NO author
    // padding and the control fell to the bare 19px blob (new_tab's
    // `#searchInput`: 19 for Chrome's 52, and everything below it 33px
    // high). Resolve every absolute unit the way the rest of layout does.
    let (author_pad_v, author_border_v) = {
        let px = |l: &Length| match l {
            Length::Percent(_) | Length::Auto => 0.0,
            other => other.to_px(font_size, rustkit_css::root_font_px(), 0.0),
        };
        (
            px(&style.padding_top) + px(&style.padding_bottom),
            px(&style.border_top_width) + px(&style.border_bottom_width),
        )
    };
    let author_pb_v = author_pad_v + author_border_v;
    // The content line is the control font's `normal` line (n58): Arial is
    // 15 at the UA 13.333px and 16 at 14px in Chrome; the old `font_size + 1`
    // read 14.33 / 15, so every styled control was 0.7–1px short.
    // CB3: an author who declared BOTH a vertical padding and a vertical border (zero and `none`
    // included) fully specified the box, so the CSS box model applies as written: the content
    // line (`line-height` when the author set one, else `normal`) plus the author's padding and
    // border. `button{font-size:16px;line-height:1;padding:0 4px;border:none}` is 16 px tall in
    // Chrome; with no author size to compose, the calibrated UA blob (22.8 at 16px) was used.
    let fully_declared = style.padding_v_declared && style.border_v_declared;
    let content_line = |font_size: f32| match style.line_height {
        rustkit_css::LineHeight::Number(n) => n * font_size,
        rustkit_css::LineHeight::Px(px) => px,
        rustkit_css::LineHeight::Normal => normal_line_height(style, font_size),
    };
    // CB3b: a BUTTON's height is three independent parts (Chrome for Testing 148: line-height:1 only
    // 22, padding:0 only 22, border:none only 20, all three declared 16 at 16px Arial): the line
    // (`line-height` when the author set one, else `normal`), the vertical padding and the vertical
    // border, each the author's when declared (zero and `none` included) and the UA's
    // (`UA_BUTTON_PADDING_V`, `UA_BUTTON_BORDER_V`) when not, so a bare button is the model too (the
    // old 19 px blob was RustKit's own number). Inputs and selects keep their own rule: they ignore `line-height`
    // here, and compose only a declared box.
    let single_line_box = |blob: f32, is_button: bool, button_line: Option<f32>| {
        if is_button {
            let (pad_sides, border_sides) = button_box_sides(style, font_size);
            let pad = pad_sides[0] + pad_sides[2];
            let border = border_sides[0] + border_sides[2];
            // A button's line-height is `normal` unless declared on the button itself (see
            // `ComputedStyle::line_height_declared`): the inherited one is reset by the UA font.
            let line = button_line.unwrap_or_else(|| {
                if style.line_height_declared {
                    content_line(font_size)
                } else {
                    normal_line_height(style, font_size)
                }
            });
            line + pad + border
        } else if fully_declared {
            normal_line_height(style, font_size) + author_pb_v
        } else if author_pb_v > 0.0 {
            normal_line_height(style, font_size) + author_pb_v
        } else {
            blob
        }
    };

    // Bare-control border-box sizes are calibrated to Chrome CfT-148 at
    // the UA control font (13.333px system-ui, PR #42): single-line
    // input/button/select build a 19px border-box (UA border included),
    // checkbox/radio 13x13, textarea 15px per row + 2px border, range
    // 16x129, color 27x50 (form-controls t8 dig, 2026-07-17: the old
    // blobs fs*1.5+8 / fs*1.5+12 / fs*1.2 measured 28/32/16 — +9/+13/+3
    // on every bare control, cascading +63px of drift down the page).
    // Scaled by font_size so author-sized controls keep proportion; at
    // the UA font the scale is 1.0 and the match to Chrome is exact.
    let ua_scale = font_size / (40.0 / 3.0);

    // Calculate intrinsic dimensions based on control type
    match control {
        FormControlType::TextInput { input_type, size, .. } => match input_type.as_str() {
            "range" => (129.0 * ua_scale, 16.0 * ua_scale),
            "color" => (50.0 * ua_scale, 27.0 * ua_scale),
            // Default text input: size=20 at the UA control font builds
            // a 149px border-box in Chrome CfT-148 (n53 form-controls
            // y-table: 149 on every bare text/email/password/number
            // input; the old 12em blob said 160).
            _ => {
                // SET3, Chrome for Testing 148 over 107 inputs
                // (docs/diagnostics/2026-11-11/set3_input_heights*): the
                // content line is the larger of the font's `normal` line and
                // a `line-height` declared on the input, then the vertical
                // padding (the author's, else the UA's 1px each side) and
                // border (the author's, else the UA's 2px each side). Before,
                // the UA border was dropped once the author set a padding
                // (31 for 35 at 13.6px with `padding: 8px 12px`),
                // `line-height` was ignored and a bare input at another font
                // size was a scaled blob.
                let normal = normal_line_height(style, font_size);
                let line = if style.line_height_declared {
                    content_line(font_size).max(normal)
                } else {
                    normal
                };
                // SET4: the width composes the same way. Chrome for Testing
                // 148 at the UA font: content 145, the UA's 2px padding and
                // 2px border each side, 153 (docs/diagnostics/2026-11-11/
                // set4_input_widths*). The 149 built here before was Chrome's
                // `padding: 0` width. The content width is built from the
                // font and `size` (SET5, `text_input_content_width`).
                // A percentage padding counts as 0 here: it resolves against
                // the containing block's width, which this intrinsic size
                // does not have (a border width cannot be a percentage).
                let px_h = |l: &Length| match l {
                    Length::Percent(_) | Length::Auto => 0.0,
                    other => other.to_px(font_size, rustkit_css::root_font_px(), 0.0),
                };
                // Sides are [top, right, bottom, left]; a side nobody
                // declared keeps the UA's value, each on its own: with
                // `padding-top: 4px` alone the bottom is still the UA's 1px
                // (Chrome for Testing 148: 24 tall, and 24 with
                // `border-top-width: 5px` alone).
                let side = |declared: bool, value: f32, ua: f32| if declared || value > 0.0 { value } else { ua };
                let pad = side(style.padding_declared[0], px_h(&style.padding_top), 1.0)
                    + side(style.padding_declared[2], px_h(&style.padding_bottom), 1.0);
                let border = side(style.border_declared[0], px_h(&style.border_top_width), 2.0)
                    + side(style.border_declared[2], px_h(&style.border_bottom_width), 2.0);
                let pad_h = side(style.padding_declared[3], px_h(&style.padding_left), 2.0)
                    + side(style.padding_declared[1], px_h(&style.padding_right), 2.0);
                let border_h = side(style.border_declared[3], px_h(&style.border_left_width), 2.0)
                    + side(style.border_declared[1], px_h(&style.border_right_width), 2.0);
                (text_input_content_width(style, font_size, *size) + pad_h + border_h, line + pad + border)
            }
        },
        FormControlType::TextArea { rows, cols, .. } => {
            // Textarea: cols × the monospace advance (0.6em) plus 18px
            // of border + vertical scrollbar gutter — Chrome builds 178
            // for cols=20 and 338 for cols=40 (n53).
            let rows = (*rows).max(2) as f32;
            let cols = (*cols).max(20) as f32;
            (
                font_size * 0.6 * cols + 18.0 * ua_scale,
                (15.0 * rows + 2.0) * ua_scale,
            )
        }
        FormControlType::Button { label, .. } => {
            // Button: measured label width plus padding (was a
            // chars-times-0.6em guess that oversized real labels ~40%).
            // Height composes author padding/border like TextInput/Select
            // (DIG-2): the css-selectors buttons (padding 8px 16px) build
            // (fs+1)+16 = 31 in Chrome; the blob said 33. Width also
            // composes when the author sets horizontal padding.
            let label_metrics = measure_text_advanced(
                label,
                &style.font_family,
                font_size,
                style.font_weight,
                style.font_style,
            );
            // The label's line is `normal` united with every fallback face
            // its text used (an emoji lifts Arial 14px from 16 to 23 in
            // Chrome 148: report's "📱 Share to Social" is 39 tall where
            // "Export as JSON" is 32). ASCII never reaches a fallback face.
            // CB3b (Prometheus nit 1): the same three-part sum as an ASCII label; only the LINE
            // differs. A declared `line-height` wins over the fallback face, as for any line.
            let fallback_line = (!label.is_ascii()
                && label_metrics.ascent > 0.0
                && matches!(style.line_height, rustkit_css::LineHeight::Normal))
            .then(|| normal_line_height(style, font_size).max(used_font_line_height(&label_metrics)));
            let height = single_line_box(19.0 * ua_scale, true, fallback_line);
            (button_border_box_width(style, font_size, label_metrics.width), height)
        }
        FormControlType::Checkbox { .. } | FormControlType::Radio { .. } => {
            // Fixed size for checkboxes and radios
            (13.0 * ua_scale, 13.0 * ua_scale)
        }
        FormControlType::Select { size, options, .. } => {
            // Chrome sizes a select to its WIDEST option (n53
            // form-controls: listbox 39 = "Item 4" 37 + 2px border;
            // dropdown 137 = ceil("A longer option text") + 20px arrow well
            // + 2px border, 60 = ceil("Select") + 22). The old 10em blob
            // built 133 for both.
            let widest = options
                .iter()
                .map(|o| {
                    measure_text_advanced(
                        o,
                        &style.font_family,
                        font_size,
                        style.font_weight,
                        style.font_style,
                    )
                    .width
                })
                .fold(0.0_f32, f32::max);
            if *size > 1 {
                // Inline listbox: 16px per visible row + 2px border.
                (
                    widest + 2.0 * ua_scale,
                    list_box_row_height(font_size) * *size as f32 + 2.0 * ua_scale,
                )
            } else {
                // Dropdown (menulist), measured in Chrome for Testing 148:
                // ceil(widest option) + a 20px arrow well (font-size does not
                // move it: 66 at 13.6px, 87 at 20px with no padding/border) +
                // the horizontal padding and border — the UA 1px border each
                // side when the style carries none. settings' #theme
                // ("System", padding .5rem .75rem, 1px border, 13.6px) is 92
                // wide; widest + 24 built 69.8. (An `appearance: none` select
                // has no arrow well in Chrome; RustKit does not carry
                // `appearance`, and the old +24 assumed the well too.)
                let px = |l: &Length| match l {
                    Length::Percent(_) | Length::Auto => 0.0,
                    other => other.to_px(font_size, rustkit_css::root_font_px(), 0.0),
                };
                let pb_h = px(&style.padding_left)
                    + px(&style.padding_right)
                    + px(&style.border_left_width)
                    + px(&style.border_right_width);
                let pb_h = if pb_h > 0.0 { pb_h } else { 2.0 };
                // Height stays the text line + padding/border: Chrome's
                // menulist adds 2px inside (#theme 35, not 33), but an
                // `appearance: none` select does not (chrome's
                // #modeSelector is 31), and RustKit does not carry
                // `appearance` yet — taking the +2 moved chrome's whole
                // sidebar 2px down on 12 board rows.
                // `appearance: none` drops the arrow well (Chrome 148: 79
                // wide for 99 with it, form_control_decoration_tests).
                let well = if style.appearance == rustkit_css::Appearance::None {
                    0.0
                } else {
                    20.0
                };
                // SET1, Chrome for Testing 148 over 69 selects
                // (docs/diagnostics/2026-11-11/set1_select_heights*): the
                // menulist's content line is round(ascent) + round(descent)
                // of its font (the line gap left out) plus 2px it keeps
                // inside, then the vertical padding (the UA's is 0) and
                // border (the UA's 1px each side when the author sets
                // none). `line-height` does not apply. 13.6px Arial with
                // padding .5rem: 12 + 3 + 2 + 16 + 2 = 35 (settings'
                // #theme). An `appearance: none` select is a plain box
                // around the text line (chrome's #modeSelector, 31).
                let height = if style.appearance == rustkit_css::Appearance::None {
                    single_line_box(19.0 * ua_scale, false, None)
                } else {
                    let m = measure_text_advanced(
                        "x",
                        &style.font_family,
                        font_size,
                        style.font_weight,
                        style.font_style,
                    );
                    let content = m.ascent.round() + m.descent.round() + 2.0;
                    // Each side on its own, as for a text input: one the
                    // author did not declare keeps the UA's 1px (Chrome for
                    // Testing 148: 23 with `border-top-width: 5px` alone).
                    let px = |l: &Length| match l {
                        Length::Percent(_) | Length::Auto => 0.0,
                        other => other.to_px(font_size, rustkit_css::root_font_px(), 0.0),
                    };
                    let side = |declared: bool, value: f32| if declared || value > 0.0 { value } else { 1.0 };
                    let border_v = side(style.border_declared[0], px(&style.border_top_width))
                        + side(style.border_declared[2], px(&style.border_bottom_width));
                    content + author_pad_v + border_v
                };
                (widest.ceil() + well + pb_h, height)
            }
        }
    }
}

/// Convert a specified size on a replaced element to a CONTENT size.
///
/// css-sizing-3 §3.1: under `box-sizing: border-box` a specified `width`,
/// `height`, `max-width` or `max-height` names the BORDER box, so the
/// element's own border and padding come out of it; under `content-box` (the
/// initial value) it names the content box already. `None` — an `auto` size —
/// stays `None`: the intrinsic size is a content size in both modes, and the
/// decoration adds OUTSIDE it. That asymmetry is the whole defect this
/// function exists for; a border-box image at its natural size is 102px wide
/// where a border-box image at `width: 102px` has a 100px content box.
///
/// A free function rather than a method so the arithmetic is testable without
/// a `LayoutBox`, and so that `layout_image` calling it is the only wiring a
/// mutation has to break.
pub fn replaced_content_size(
    specified: Option<f32>,
    decoration: f32,
    border_box_sizing: bool,
) -> Option<f32> {
    specified.map(|size| {
        if border_box_sizing {
            (size - decoration).max(0.0)
        } else {
            size
        }
    })
}

/// Cross a known CONTENT size to the other axis through a preferred aspect
/// ratio, honouring the box the ratio spans.
///
/// css-sizing-4 §4: `aspect-ratio` applies to the box named by `box-sizing`,
/// so under `border-box` the ratio spans the element's own decoration and the
/// derived axis has to give its decoration back. MEASURED against Chrome 148
/// on a 1px-bordered 100x100 image with `aspect-ratio: 16/9`:
///
/// ```text
/// box-sizing: border-box ; width: 160px  ->  border box 160.0000 x 90.0000
/// box-sizing: content-box; width: 160px  ->  border box 162.0000 x 92.0000
/// ```
///
/// If the ratio spanned the content box in both modes the border-box case
/// would build 90.875 tall, which is what makes this branch load-bearing
/// rather than cosmetic.
pub fn ratio_cross_content_size(
    known_content: f32,
    known_decoration: f32,
    derived_decoration: f32,
    ratio: f32,
    known_is_width: bool,
    border_box_sizing: bool,
) -> f32 {
    let known_ratio_box = if border_box_sizing {
        known_content + known_decoration
    } else {
        known_content
    };
    let derived_ratio_box = if known_is_width {
        known_ratio_box / ratio
    } else {
        known_ratio_box * ratio
    };
    if border_box_sizing {
        (derived_ratio_box - derived_decoration).max(0.0)
    } else {
        derived_ratio_box.max(0.0)
    }
}

/// Resolve a replaced element's specified sizes against a preferred aspect
/// ratio, returning CONTENT sizes.
///
/// css-sizing-4 §4/§5.1: a specified `aspect-ratio` REPLACES the element's
/// natural ratio. Until 2026-08-23 `style.aspect_ratio` was consulted only on
/// the block-height path, so it never reached a replaced element at all and
/// images-intrinsic test11 (`width: 160px; aspect-ratio: 16/9`) built 160x160
/// where Chrome builds 160x90.
///
/// The four cases, each MEASURED against Chrome 148 rather than derived
/// (100x100 natural image, `border: 1px solid red`, `aspect-ratio: 16/9`):
///
/// ```text
/// width and height both set   border-box   160x200   ratio ignored
/// width set, height auto      border-box   160x90    height from the ratio
/// height set, width auto      border-box   160x90    width from the ratio
/// both auto                   border-box   102x57.375
///                             content-box  102x58.25 natural width, then ratio
/// ```
///
/// A free function for the same reason as `replaced_content_size`: the case
/// analysis is the part that can be wrong, and `layout_image` calling it is
/// the only wiring a mutation has to break.
pub fn preferred_ratio_sizes(
    explicit_width: Option<f32>,
    explicit_height: Option<f32>,
    natural_width: Option<f32>,
    ratio: Option<f32>,
    horizontal_decoration: f32,
    vertical_decoration: f32,
    border_box_sizing: bool,
) -> (Option<f32>, Option<f32>) {
    let ratio = match ratio {
        Some(r) if r > 0.0 && r.is_finite() => r,
        _ => return (explicit_width, explicit_height),
    };
    match (explicit_width, explicit_height) {
        // Both specified: the ratio does not get a vote.
        (Some(_), Some(_)) => (explicit_width, explicit_height),
        (Some(w), None) => (
            Some(w),
            Some(ratio_cross_content_size(
                w,
                horizontal_decoration,
                vertical_decoration,
                ratio,
                true,
                border_box_sizing,
            )),
        ),
        (None, Some(h)) => (
            Some(ratio_cross_content_size(
                h,
                vertical_decoration,
                horizontal_decoration,
                ratio,
                false,
                border_box_sizing,
            )),
            Some(h),
        ),
        // Both auto: the natural width is the used width and the ratio names
        // the height. The natural HEIGHT is discarded — that is what "replaces
        // the natural ratio" means.
        (None, None) => match natural_width {
            Some(nw) if nw > 0.0 => (
                Some(nw),
                Some(ratio_cross_content_size(
                    nw,
                    horizontal_decoration,
                    vertical_decoration,
                    ratio,
                    true,
                    border_box_sizing,
                )),
            ),
            _ => (None, None),
        },
    }
}

impl LayoutBox {
    /// Layout a replaced element (image), resolving percentage heights
    /// against `containing_block.content.height`.
    #[cfg(test)]
    pub(crate) fn layout_image(
        &mut self,
        natural_width: f32,
        natural_height: f32,
        containing_block: &Dimensions,
    ) {
        self.layout_image_in(
            natural_width,
            natural_height,
            containing_block,
            Some(containing_block.content.height),
        );
    }

    /// Layout a replaced element (image). `percent_height_base` is the
    /// containing block's DEFINITE content height; `None` means it has none.
    /// On the flow path `containing_block.content.height` is the parent's
    /// cursor, not its height, so a percentage read from it resolved against
    /// the line position: google's logo (`max-height: 100%`, first in its
    /// block) came out 0x0. A percentage of an indefinite height is `auto`
    /// for `height` and `none` for `max-height` (CSS 2.1 §10.5, §10.7).
    pub(crate) fn layout_image_in(
        &mut self,
        natural_width: f32,
        natural_height: f32,
        containing_block: &Dimensions,
        percent_height_base: Option<f32>,
    ) {
        // A replaced element carries its own box decoration. Until 2026-08-22
        // this function left margin/border/padding at zero, so `border_box()`
        // WAS the content box and an image at its natural size never gained
        // its border: images-intrinsic test1 (100x100 natural,
        // `border: 1px solid red`) measured 100 where Chrome builds 102.
        // The eleven sized tests on that page hid it — under the corpus's
        // `box-sizing: border-box` a specified size IS the border box, so a
        // renderer that ignores the border and one that subtracts it agree
        // on every box except the `auto` one.
        let cb_width = containing_block.content.width;
        {
            // Through `length_to_px`, which knows the box's font size and the
            // viewport: `to_px(16.0, 16.0, ..)` took `2vw` padding for 0.
            let px = |l: &Length| self.length_to_px(l, cb_width);
            let edges = |t, r, b, l| EdgeSizes {
                top: px(t),
                right: px(r),
                bottom: px(b),
                left: px(l),
            };
            let st = &self.style;
            let margin = edges(
                &st.margin_top,
                &st.margin_right,
                &st.margin_bottom,
                &st.margin_left,
            );
            let border = edges(
                &st.border_top_width,
                &st.border_right_width,
                &st.border_bottom_width,
                &st.border_left_width,
            );
            let padding = edges(
                &st.padding_top,
                &st.padding_right,
                &st.padding_bottom,
                &st.padding_left,
            );
            let d = &mut self.dimensions;
            d.margin = margin;
            d.border = border;
            d.padding = padding;
        }
        let horizontal_decoration = self.dimensions.border.left
            + self.dimensions.border_with_gutter().right
            + self.dimensions.padding.left
            + self.dimensions.padding.right;
        let vertical_decoration = self.dimensions.border.top
            + self.dimensions.border_with_gutter().bottom
            + self.dimensions.padding.top
            + self.dimensions.padding.bottom;
        let border_box_sizing = self.style.box_sizing == BoxSizing::BorderBox;

        // Calculate explicit dimensions from style. Every specified size below
        // (width/height and the maxima) is converted to a CONTENT size, since
        // that is what the intrinsic-sizing rules and `dimensions.content` are
        // expressed in; `auto` stays absent and takes the natural size.
        let explicit_width = replaced_content_size(
            self.replaced_length(&self.style.width, Some(cb_width)),
            horizontal_decoration,
            border_box_sizing,
        );

        let explicit_height = replaced_content_size(
            self.replaced_length(&self.style.height, percent_height_base),
            vertical_decoration,
            border_box_sizing,
        );
        // Which axes the page left to the ratio: a minimum that grows the
        // other axis takes these along and leaves a specified size alone.
        let (width_is_auto, height_is_auto) = (explicit_width.is_none(), explicit_height.is_none());
        // No natural ratio (`NO_RATIO_KEY_PREFIX`): an axis the page left `auto` is its
        // natural size, and nothing below scales one axis by the other.
        let no_ratio = matches!(&self.box_type, BoxType::Image { url, .. } if key_has_no_ratio(url))
            && self.style.aspect_ratio.is_none();
        let (explicit_width, explicit_height, width_is_auto, height_is_auto) = if no_ratio {
            (
                Some(explicit_width.unwrap_or(natural_width)),
                Some(explicit_height.unwrap_or(natural_height)),
                false,
                false,
            )
        } else {
            (explicit_width, explicit_height, width_is_auto, height_is_auto)
        };

        // A specified `aspect-ratio` replaces the natural ratio before the
        // intrinsic-sizing rules run, so a missing axis is derived from the
        // ratio rather than from the image's own proportions.
        let (explicit_width, explicit_height) = preferred_ratio_sizes(
            explicit_width,
            explicit_height,
            if natural_width > 0.0 {
                Some(natural_width)
            } else {
                None
            },
            // `auto <ratio>`: the natural ratio wins when there is one.
            if self.style.aspect_ratio_auto && natural_width > 0.0 && natural_height > 0.0 {
                None
            } else {
                self.style.aspect_ratio
            },
            horizontal_decoration,
            vertical_decoration,
            border_box_sizing,
        );

        // Determine final dimensions using intrinsic size calculation
        let (mut width, mut height) = crate::images::calculate_intrinsic_size(
            if natural_width > 0.0 {
                Some(natural_width)
            } else {
                None
            },
            if natural_height > 0.0 {
                Some(natural_height)
            } else {
                None
            },
            explicit_width,
            explicit_height,
            containing_block.content.width,
        );

        // CSS 2.1 §10.4: max-width/max-height constrain replaced elements while
        // preserving the aspect ratio (max-width applied first, then max-height,
        // matching the constraint-violation table for the common cases).
        let max_width = replaced_content_size(
            self.replaced_length(&self.style.max_width, Some(cb_width)),
            horizontal_decoration,
            border_box_sizing,
        );
        let max_height = replaced_content_size(
            self.replaced_length(&self.style.max_height, percent_height_base),
            vertical_decoration,
            border_box_sizing,
        );
        // A specified height stays when `max-width` narrows the box: only a
        // height the page left to the ratio follows the clamp (IMG1; Chrome
        // 148: `width=300 height=100` under `max-width: 100%` in a 200px
        // box is 200x100, not 200x67). The `max-height` clamp below still
        // scales any width: an inline `<svg>` with a viewBox and no size
        // carries `width: 100%` as its stand-in for `auto`.
        if let Some(mw) = max_width {
            if width > mw && width > 0.0 {
                height = if height > 0.0 && height_is_auto {
                    mw * height / width
                } else {
                    height
                };
                width = mw;
            }
        }
        if let Some(mh) = max_height {
            if height > mh && height > 0.0 {
                width = if width > 0.0 && !no_ratio {
                    mh * width / height
                } else {
                    width
                };
                height = mh;
            }
        }

        // `min-width` and `min-height` (CSS 2.1 §10.4, §10.7), which were not
        // read here at all. A minimum wins over a maximum, and an axis the
        // page left `auto` follows the grown one across the ratio; a
        // specified axis stays (measured: `width: 16px; min-width: 2em` at a
        // 14px font is 28x28, `16px x 16px; min-height: 32px` is 16x32).
        let min_width = replaced_content_size(
            self.replaced_length(&self.style.min_width, Some(cb_width)),
            horizontal_decoration,
            border_box_sizing,
        );
        let min_height = replaced_content_size(
            self.replaced_length(&self.style.min_height, percent_height_base),
            vertical_decoration,
            border_box_sizing,
        );
        if let Some(mw) = min_width {
            if width < mw {
                if height_is_auto && width > 0.0 {
                    height = mw * height / width;
                }
                width = mw;
            }
        }
        if let Some(mh) = min_height {
            if height < mh {
                if width_is_auto && height > 0.0 {
                    width = mh * width / height;
                }
                height = mh;
            }
        }

        // Position within containing block. The CONTENT box sits inside this
        // element's own margin/border/padding, so the BORDER box starts at the
        // containing block's content edge — the same offsets
        // `calculate_block_position` applies to a block box.
        self.dimensions.content.x = containing_block.content.x
            + self.dimensions.margin.left
            + self.dimensions.border.left
            + self.dimensions.padding.left;
        self.dimensions.content.y = containing_block.content.y
            + containing_block.content.height
            + self.dimensions.margin.top
            + self.dimensions.border.top
            + self.dimensions.padding.top;
        self.dimensions.content.width = width;
        self.dimensions.content.height = height;
        self.layout_replaced_overlay();
    }

    /// A replaced box's only children are a media element's controls (MEDIA-AVF M1
    /// step 5, a user-agent shadow tree): they are laid out as blocks in its content
    /// box, which is final, and never size it. A later move of the box moves them
    /// (`shift_subtree`).
    pub(crate) fn layout_replaced_overlay(&mut self) {
        if self.children.is_empty() {
            return;
        }
        let content = self.dimensions.content;
        // The controls fill the box: their root is as tall as the box's content,
        // which is definite here whatever the element's own `height` says (an
        // `<audio>`'s is `auto`).
        for child in &mut self.children {
            child.style.height = Length::Px(content.height);
        }
        self.layout_block_children(Some(content.height));
        self.dimensions.content = content;
    }

    /// The content width of a replaced box whose `width` is `auto`, where no
    /// containing block works it out (`layout_image_in` does that for a box
    /// in flow): a flex base size and a min/max-content contribution. The
    /// USED height crosses the natural ratio (css-sizing-4 "transferred
    /// size"): `height` bounded by `max-height` and then `min-height`, or
    /// the natural height bounded the same way (CSS 2.1 §10.4, §10.7). A
    /// box whose height nothing changes is its natural width. `None` for a
    /// box that is not replaced, has no natural width, or whose width the
    /// page gave.
    ///
    /// `percent_height_base` is what a percentage `height`, `min-height` or
    /// `max-height` refers to, when the caller knows it: a flex container's
    /// definite cross size. With `None` a percentage counts as `auto`.
    ///
    /// The flex pass and the width estimators each read `natural_width`
    /// alone, or nothing: reddit's wordmark (`<svg viewBox="0 0 514 149"
    /// style="height: 22px">`) was 514 wide as a row item and 0 wide to the
    /// flex link around it, for Chrome's 75.89.
    pub(crate) fn replaced_auto_content_width(&self, percent_height_base: Option<f32>) -> Option<f32> {
        let BoxType::Image {
            natural_width,
            natural_height,
            ..
        } = &self.box_type
        else {
            return None;
        };
        if !matches!(self.style.width, Length::Auto) || *natural_width <= 0.0 {
            return None;
        }
        // No natural ratio: the height never reaches the width.
        if matches!(&self.box_type, BoxType::Image { url, .. } if key_has_no_ratio(url)) && self.style.aspect_ratio.is_none() {
            return Some(*natural_width);
        }
        let s = &self.style;
        let vertical_decoration = [&s.padding_top, &s.padding_bottom, &s.border_top_width, &s.border_bottom_width]
            .iter()
            .map(|l| self.length_to_px(l, 0.0))
            .sum();
        if *natural_height <= 0.0 {
            return Some(*natural_width);
        }
        let content_height = |length: &Length| {
            replaced_content_size(
                self.replaced_length(length, percent_height_base),
                vertical_decoration,
                s.box_sizing == BoxSizing::BorderBox,
            )
        };
        // §10.7: the maximum first, then the minimum, so the minimum wins.
        let bounded = |h: f32| {
            let h = content_height(&s.max_height).map_or(h, |max| h.min(max));
            content_height(&s.min_height).map_or(h, |min| h.max(min))
        };
        let used_height = bounded(content_height(&s.height).unwrap_or(*natural_height));
        Some(if (used_height - natural_height).abs() < 0.005 {
            *natural_width
        } else {
            used_height * natural_width / natural_height
        })
    }

    /// Whether `height`, `min-height` or `max-height` is a percentage that
    /// `replaced_auto_content_width` could not resolve. Its answer is then
    /// the natural width, which is right for a size the box may still be
    /// given and wrong as a minimum: `header { display: flex; height: 60px }
    /// img { height: 100% }` could not shrink below its natural 514.
    pub(crate) fn replaced_height_percentage_is_unresolved(&self, percent_height_base: Option<f32>) -> bool {
        let s = &self.style;
        percent_height_base.is_none()
            && [&s.height, &s.min_height, &s.max_height]
                .iter()
                .any(|l| matches!(l, Length::Percent(_)))
    }

    /// A specified size on a replaced element in pixels, or `None` for
    /// `auto`. `percent_base` is what a percentage refers to; `None` means
    /// that base is indefinite, and a percentage of it is `auto` (`none` for a
    /// maximum). Until 2026-10-07 only `px` and percentages were read here,
    /// so `svg { width: 1em; height: 1em }`, the usual way to size an icon to
    /// its text, came out at the viewBox size.
    pub(crate) fn replaced_length(&self, length: &Length, percent_base: Option<f32>) -> Option<f32> {
        match length {
            Length::Auto | Length::FitContent => None,
            Length::Px(px) => Some(*px),
            Length::Percent(pct) => percent_base.map(|base| pct / 100.0 * base),
            Length::Em(_)
            | Length::Rem(_)
            | Length::Vw(_)
            | Length::Vh(_)
            | Length::Vmin(_)
            | Length::Vmax(_) => Some(self.length_to_px(length, 0.0)),
            // These may hold a percentage. Against an indefinite base it
            // counts as zero, and a result that is not positive is `auto`.
            Length::Min(_) | Length::Max(_) | Length::Clamp(_) | Length::Calc(_) => {
                let px = self.length_to_px(length, percent_base.unwrap_or(0.0));
                (percent_base.is_some() || px > 0.0).then_some(px)
            }
            _ => None,
        }
    }

    /// Layout a form control (input, button, textarea, etc.)
    /// Layout a form control. `percent_height_base` is the containing block's
    /// definite content height, as for `layout_image_in`: the height of
    /// `containing_block` itself is the parent's flow cursor on the flow path.
    /// The padding + border (horizontal, vertical) a content-box text
    /// control adds around an author width/height (CH2.B17); `(0, 0)` for
    /// `box-sizing: border-box` and every other control. Chrome 143 UA:
    /// text input `padding: 1px 2px; border: 2px inset`, textarea
    /// `padding: 2px; border: 1px solid`, `type=search` border-box. A side
    /// the author left unset (`Length::Zero`) takes the UA value; a side
    /// whose border style is `none` has no border.
    pub(crate) fn content_box_control_extra(&self, control: &FormControlType, cb_width: f32) -> (f32, f32) {
        if self.style.box_sizing == BoxSizing::BorderBox {
            return (0.0, 0.0);
        }
        self.control_edge_extent(control, cb_width)
    }

    /// The horizontal and vertical extent of a text control's padding and
    /// border (the author's where set, Chrome's UA values where not),
    /// whatever its `box-sizing`: the least its border box can be.
    /// `(0, 0)` for every other control.
    pub(crate) fn control_edge_extent(&self, control: &FormControlType, cb_width: f32) -> (f32, f32) {
        let (ua_pad_v, ua_pad_h, ua_border) = match control {
            FormControlType::TextInput { input_type, .. } => {
                let t = input_type.to_ascii_lowercase();
                if !matches!(t.as_str(), "" | "text" | "password" | "email" | "url" | "tel" | "number") {
                    return (0.0, 0.0);
                }
                (1.0, 2.0, 2.0)
            }
            FormControlType::TextArea { .. } => (2.0, 2.0, 1.0),
            _ => return (0.0, 0.0),
        };
        let pad = |l: &Length, ua: f32| match l {
            Length::Zero => ua,
            other => self.length_to_px(other, cb_width),
        };
        // `border: none` / `border-style: none` is the only way the style
        // is None (the computed default is Solid), so test it first.
        let border = |w: &Length, s: BorderStyle| {
            if s == BorderStyle::None {
                0.0
            } else if matches!(w, Length::Zero) {
                ua_border
            } else {
                self.length_to_px(w, cb_width)
            }
        };
        let st = &self.style;
        (
            pad(&st.padding_left, ua_pad_h)
                + pad(&st.padding_right, ua_pad_h)
                + border(&st.border_left_width, st.border_left_style)
                + border(&st.border_right_width, st.border_right_style),
            pad(&st.padding_top, ua_pad_v)
                + pad(&st.padding_bottom, ua_pad_v)
                + border(&st.border_top_width, st.border_top_style)
                + border(&st.border_bottom_width, st.border_bottom_style),
        )
    }

    pub(crate) fn layout_form_control(
        &mut self,
        control: FormControlType,
        containing_block: &Dimensions,
        percent_height_base: Option<f32>,
    ) {
        let font_size = match self.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };

        let (intrinsic_width, intrinsic_height) = form_control_intrinsic_size(&self.style, &control);

        // CSS 2.1 §10.1: a `position: fixed` control's containing block is
        // the viewport, so its percentages resolve against the viewport, not
        // against the box that laid it out (whose height here is its flow
        // cursor). A fixed `<input>` with `height: 50%` was its intrinsic
        // 19px against Chromium's half viewport (CH2.B13). Bare unit trees
        // with no viewport keep the passed block.
        let fixed_viewport = (self.position == Position::Fixed
            && self.viewport.0 > 0.0
            && self.viewport.1 > 0.0)
            .then_some(self.viewport);
        let width_base = fixed_viewport.map_or(containing_block.content.width, |v| v.0);
        let percent_height_base = match fixed_viewport {
            Some(v) => Some(v.1),
            None => percent_height_base,
        };

        // Override with explicit CSS dimensions if specified, but always fall back to intrinsic
        // if the explicit value resolves to zero (e.g., percent of zero-height container)
        // CH2.B17: Chrome's UA sheet leaves text inputs and textareas
        // `box-sizing: content-box`, so an author width/height sizes the
        // content box and the border box adds padding and border; the
        // content rect here IS the border box, so add them.
        let (extra_w, extra_h) = self.content_box_control_extra(&control, width_base);

        let width = match self.style.width {
            Length::Px(px) if px > 0.0 => px + extra_w,
            Length::Percent(pct) => {
                let resolved = pct / 100.0 * width_base;
                if resolved > 0.0 {
                    resolved + extra_w
                } else {
                    intrinsic_width
                }
            }
            Length::Em(em) if em > 0.0 => em * font_size + extra_w,
            // css-sizing-3 §3.1: a button's `min-content` is its longest word plus the horizontal
            // padding and border (Chrome 148: "Medium Button" 72.91, where max-content is 123.61).
            Length::Auto if self.style.width_min_content && matches!(control, FormControlType::Button { .. }) => {
                crate::grid::form_control_min_content_width(&self.style, &control)
            }
            Length::Auto | Length::Zero => intrinsic_width,
            // `vw`, `rem`, `calc()` and the rest: only px/%/em were read, so
            // a `width: calc(25vw + 10px)` button kept its intrinsic width
            // (CH2.B13).
            ref other => {
                let resolved = self.length_to_px(other, width_base);
                if resolved > 0.0 {
                    resolved + extra_w
                } else {
                    intrinsic_width
                }
            }
        };

        // A drop-down select is `box-sizing: border-box` (the UA's), so an author width sizes its
        // border box, which is never narrower than its horizontal padding + border: Chrome for
        // Testing 148 builds `width: 100%` in a 0px block as that floor (chrome.html's collapsed
        // sidebar: 24, where the intrinsic-width fallback above built 105), and 100% of 10px as
        // 24 too. An auto width stays intrinsic. Author `box-sizing` is not read: RustKit's
        // computed default is `content-box` for every element, so an author `content-box` on a
        // select (where Chrome would add the padding and border) cannot be told apart from none
        // until the UA sheet sets the select's `border-box`; nothing pins it yet.
        let width = match (&control, &self.style.width) {
            (FormControlType::Select { size, .. }, w) if *size <= 1 && !matches!(w, Length::Auto | Length::Zero) => {
                let [_, right, _, left] = self.drop_down_edges(font_size);
                let resolved = match w {
                    Length::Percent(pct) => pct / 100.0 * width_base,
                    other => self.length_to_px(other, width_base),
                };
                resolved.max(left + right)
            }
            _ => width,
        };

        let height = match self.style.height {
            Length::Px(px) if px > 0.0 => px + extra_h,
            // CSS 2.1 §10.5: `auto` under a content-sized parent.
            Length::Percent(_) if fixed_viewport.is_none() && self.percent_height_computes_to_auto() => {
                intrinsic_height
            }
            Length::Percent(pct) => {
                // The parent's definite height where the caller knows one. The
                // containing block's own height is the flow cursor (zero on a
                // line), so until 2026-10-07 `height: 100%` on a control was
                // its intrinsic height: ebay's search input sat 22.8px tall in
                // a 40px slot.
                let base = percent_height_base.unwrap_or(containing_block.content.height);
                let resolved = pct / 100.0 * base;
                // CRITICAL: Fall back to intrinsic height if percent resolves to 0
                // This fixes form controls in flex containers before flex layout runs
                if resolved > 0.0 {
                    resolved + extra_h
                } else {
                    intrinsic_height
                }
            }
            Length::Em(em) if em > 0.0 => em * font_size + extra_h,
            Length::Auto | Length::Zero => intrinsic_height,
            // `vh`, `rem`, `calc()` and the rest, as for the width: an
            // `<input>` with `height: 50vh` was 19 tall (Chromium 300).
            ref other => {
                let base = percent_height_base.unwrap_or(containing_block.content.height);
                let resolved = self.length_to_px(other, base);
                if resolved > 0.0 {
                    resolved + extra_h
                } else {
                    intrinsic_height
                }
            }
        };

        // CSS 2.1 §10.4 / §10.7: min/max sizes clamp a control as any box,
        // max first, then min (min wins). They name the same box `width`
        // and `height` do, so a content-box text control adds its padding
        // and border (CH2.B17b: `min-width: 60px` was ignored, 28 wide where
        // Chromium builds 68; `max-width: 40px` left a 100px input 108).
        // A percentage height against an indefinite base does not apply.
        let clamp = |size: f32, min: &Length, max: &Length, base: Option<f32>, extra: f32| {
            let mut size = size;
            if let Some(mx) = self.replaced_length(max, base) {
                size = size.min(mx + extra);
            }
            if let Some(mn) = self.replaced_length(min, base) {
                size = size.max(mn + extra);
            }
            size
        };
        let width = clamp(width, &self.style.min_width, &self.style.max_width, Some(width_base), extra_w);
        let height = clamp(height, &self.style.min_height, &self.style.max_height, percent_height_base, extra_h);

        // CSS Sizing 3 §3: the content box is floored at zero, so the
        // border box is never smaller than the control's padding plus
        // border, whichever box the author's lengths name. A content-box
        // control gets that from `extra` above; a `box-sizing: border-box`
        // one has `extra` 0, and `max-width: 10px` on 20px padding and 3px
        // borders made a 10px box where Chromium builds 46 (#985 R1 HOLD).
        let (edges_w, edges_h) = self.control_edge_extent(&control, width_base);
        let width = width.max(edges_w);
        let height = height.max(edges_h);

        // CB3d: a button's label wraps inside its border box when the width is narrower than the
        // label (a fixed `width`, `min-content`, a flexed or stretched width), one more line height
        // per line (Chrome 148: "Medium Button" in `width: 120px` is 42 tall, 24 on one line).
        // `white-space: nowrap`/`pre` keep one line; an author `height` is the author's.
        let height = match &control {
            FormControlType::Button { label, .. } if matches!(self.style.height, Length::Auto | Length::Zero) => {
                let (pad_sides, border_sides) = button_box_sides(&self.style, font_size);
                let inner = (width - pad_sides[1] - pad_sides[3] - border_sides[1] - border_sides[3]).max(0.0);
                let lines = crate::grid::wrapped_line_count(label, &self.style, inner);
                let line = (intrinsic_height - pad_sides[0] - pad_sides[2] - border_sides[0] - border_sides[2]).max(0.0);
                height.max(intrinsic_height + (lines.saturating_sub(1)) as f32 * line)
            }
            _ => height,
        };

        // Author margins are part of the control's margin box: the line box
        // advances by them and its height counts them (css-selectors §4/§6:
        // `input{margin:4px 0}` / `button{margin:4px}` rows built 37.5/33.5
        // where Chrome builds 43/39 — the margins were never resolved, so
        // margin_box() was the bare rect). The blob/composed height above is
        // the BORDER box, so padding/border stay folded into content here.
        let cw = width_base;
        self.dimensions.margin.top = self.length_to_px(&self.style.margin_top, cw);
        self.dimensions.margin.bottom = self.length_to_px(&self.style.margin_bottom, cw);
        self.dimensions.margin.left = self.length_to_px(&self.style.margin_left, cw);
        self.dimensions.margin.right = self.length_to_px(&self.style.margin_right, cw);

        // Position within containing block (the inline path re-places the
        // box from its margin edge; the block path lands here).
        self.dimensions.content.x = containing_block.content.x + self.dimensions.margin.left;
        self.dimensions.content.y = containing_block.content.y
            + containing_block.content.height
            + self.dimensions.margin.top;
        self.dimensions.content.width = width;
        self.dimensions.content.height = height;
    }
}
