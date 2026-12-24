use super::*;

impl layout_ctx::LayoutCtx {
    pub(crate) fn apply_style_property(&self, style: &mut ComputedStyle, property: &str, value: &str) {
        let inherited = style.font_weight;
        self.apply_style_property_with_weight(style, property, value, inherited);
    }

    pub(crate) fn apply_style_property_with_weight(
        &self,
        style: &mut ComputedStyle,
        property: &str,
        value: &str,
        inherited_weight: rustkit_css::FontWeight,
    ) {
        let value = value.trim();

        // Logical properties (css-logical-1) had no arms, so Tailwind's
        // `ms-*`/`px-*`/`start-*` utilities and `margin-inline: auto`
        // centering were dropped. Map them onto the physical sides the
        // element's writing mode and direction give (`flow_side`; layout
        // itself lays out horizontal-tb ltr). A two-value shorthand is
        // `start end`; one value sets both.
        if let Some(physical) = logical_to_physical(property) {
            // The sides land where the element's writing mode and direction put them
            // (css-logical-1 §4): in rtl `margin-inline-end` is `margin-left`.
            let flow = style.logical_flow;
            let side = |p: &'static str| flow_side(p, flow);
            match physical {
                LogicalMapping::Side(p) => self.apply_style_property(style, &side(p), value),
                LogicalMapping::Pair(start, end) => {
                    // Split at top-level whitespace: one value may be
                    // `rgb(1, 2, 3)` or `calc(1px + 2px)`.
                    let parts = split_top_level_whitespace(value);
                    let (a, b) = match parts.as_slice() {
                        [one] => (*one, *one),
                        [a, b] => (*a, *b),
                        _ => return,
                    };
                    self.apply_style_property(style, &side(start), a);
                    self.apply_style_property(style, &side(end), b);
                }
                LogicalMapping::Both(start, end) => {
                    self.apply_style_property(style, &side(start), value);
                    self.apply_style_property(style, &side(end), value);
                }
            }
            return;
        }

        // Which vertical box sides the author declared, zero and `none` included: a form
        // control keeps the UA's padding and border on a side nobody declared (CB3).
        if matches!(
            property,
            "padding" | "padding-top" | "padding-bottom"
        ) {
            style.padding_v_declared = true;
        }
        if matches!(property, "line-height" | "font") {
            style.line_height_declared = true;
        }
        // The same, side by side (CB3c): top, right, bottom, left.
        {
            let sides = |name: &str| -> &'static [usize] {
                match name {
                    "padding" | "border" | "border-width" | "border-style" => &[0, 1, 2, 3],
                    "padding-top" | "border-top" | "border-top-width" | "border-top-style" => &[0],
                    "padding-right" | "border-right" | "border-right-width" | "border-right-style" => &[1],
                    "padding-bottom" | "border-bottom" | "border-bottom-width" | "border-bottom-style" => &[2],
                    "padding-left" | "border-left" | "border-left-width" | "border-left-style" => &[3],
                    _ => &[],
                }
            };
            if property.starts_with("padding") {
                for &i in sides(property) {
                    style.padding_declared[i] = true;
                }
            } else if property.starts_with("border") {
                // A STYLE sets the width only when it is `none`/`hidden` (width 0); any other
                // style alone leaves the UA's width.
                let style_only = property.ends_with("-style");
                let zeroing = value.split_whitespace().any(|t| matches!(t, "none" | "hidden"));
                if !style_only || zeroing {
                    for &i in sides(property) {
                        style.border_declared[i] = true;
                    }
                }
            }
        }
        if matches!(
            property,
            "border"
                | "border-top"
                | "border-bottom"
                | "border-width"
                | "border-style"
                | "border-top-width"
                | "border-bottom-width"
                | "border-top-style"
                | "border-bottom-style"
        ) {
            style.border_v_declared = true;
        }

        // Handle CSS-wide keywords
        // inherit: use the computed value from the parent (already handled by inherit_from)
        // initial: use the property's initial value
        // unset: for inherited properties, acts like inherit; for non-inherited, acts like initial
        //
        // A background longhand's keyword here (`inherit` reaches this only with no parent: the
        // root) is its initial value, written to the layers and recorded, so a later image does
        // not replay an earlier `cover` (#1813 R1). They used to keep the earlier value.
        if matches!(value, "inherit" | "initial" | "unset")
            && rustkit_css::background::BackgroundLonghands::records(property)
        {
            style.background_longhands.reset(property);
            style.background_longhands.apply(&mut style.background_layers);
            return;
        }
        match value {
            "inherit" | "unset" if property == "font-weight" => {
                style.font_weight = inherited_weight;
                return;
            }
            "inherit" => {
                // Skip - the property will keep its inherited value
                return;
            }
            "initial" => {
                // Reset to initial value based on property
                self.apply_initial_value(style, property);
                return;
            }
            "unset" => {
                // For inherited properties (color, font-*), skip (keeps inherited value)
                // For non-inherited properties, apply initial
                if is_inherited_property(property) {
                    return;
                } else {
                    self.apply_initial_value(style, property);
                    return;
                }
            }
            "revert" | "revert-layer" => {
                if let Some((sides, parts)) = border_property_parts(property) {
                    revert_border(style, sides, parts, value == "revert-layer");
                    return;
                }
            }
            _ => {}
        }

        match property {
            "color" => {
                if let Some(color) = parse_color(value) {
                    style.color = color;
                }
            }
            "background-color" => {
                if let Some(color) = parse_color(value) {
                    style.background_color = color;
                }
            }
            "background" | "background-image" => {
                // Handle multiple backgrounds (comma-separated)
                // CSS background layers are painted bottom-to-top
                // In the shorthand, the first layer is topmost, last is bottommost
                let layer_strs: Vec<&str> = split_by_comma(value);

                // Another engine's prefixed image (`-moz-linear-gradient(`,
                // `-o-`, `-ms-`) does not parse in Chrome, which drops the
                // whole declaration: the earlier background stays.
                let foreign = layer_strs.iter().any(|layer| {
                    split_top_level_whitespace(layer).into_iter().any(|token| {
                        let token = token.to_ascii_lowercase();
                        ["-moz-", "-ms-", "-o-"].iter().any(|p| token.starts_with(p))
                    })
                });
                if foreign {
                    return;
                }

                // Parse every layer before touching the style: a value
                // that does not parse is dropped whole (css-syntax-3 §8),
                // so `background: red; background: junk(1)` stays red. It
                // used to clear the layers and the colour first, then skip
                // the token it could not read.
                let shorthand = property == "background";
                let mut color = None;
                let mut layers = Vec::new();
                let mut shorthand_layers = Vec::new();
                // Process layers in reverse order so index 0 is bottommost
                for layer_str in layer_strs.iter().rev() {
                    let layer_str = layer_str.trim();
                    if layer_str.is_empty() {
                        continue;
                    }

                    // Check for color (goes to background_color, not layers)
                    if let Some(c) = parse_color(layer_str) {
                        color = Some(c);
                        continue;
                    }
                    // The shorthand's layer names its image, position, size,
                    // repeat and boxes in any order, and a colour beside
                    // them (`#fff url(a.png) no-repeat center / cover`).
                    // `background-image` is the image alone.
                    let layer = if shorthand {
                        let Some((c, layer)) = shorthand_layer_parts(layer_str) else {
                            return;
                        };
                        if c.is_some() {
                            color = c;
                        }
                        // Every layer's size, position, repeat and origin are recorded,
                        // one with no image too (#1813 R2: the lazy-load pattern).
                        shorthand_layers.push(layer.clone());
                        (!matches!(layer.image, rustkit_css::BackgroundImage::None)).then_some(layer)
                    } else {
                        match parse_background_layer(layer_str) {
                            // A bad url (`url(a(b.png)`) is an invalid value:
                            // the declaration is dropped and the image the
                            // cascade had stays, as in Chromium (CH2.E29). It
                            // used to clear the layers, so a bad inline url
                            // wiped a stylesheet's image.
                            None if layer_str
                                .get(..4)
                                .is_some_and(|h| h.eq_ignore_ascii_case("url(")) =>
                            {
                                return;
                            }
                            layer => layer,
                        }
                    };
                    layers.extend(layer);
                }

                // Clear existing layers when setting new background
                style.background_layers.clear();
                // The legacy gradient goes with them: paint falls back to
                // it, so `background: none` over a gradient kept the
                // gradient.
                style.background_gradient = None;
                // The shorthand resets every longhand it does not name
                // (css-backgrounds-3 §3.10), the colour included. It only
                // ever SET a colour, so `background: none`, `0 0`, `unset`,
                // `initial` or an image alone over an earlier colour left
                // that colour painted.
                if shorthand {
                    style.background_color = color.unwrap_or(rustkit_css::Color::TRANSPARENT);
                } else if let Some(color) = color {
                    style.background_color = color;
                }
                for layer in layers {
                    // Also set legacy field for backwards compatibility
                    if let rustkit_css::BackgroundImage::Gradient(ref gradient) = layer.image {
                        style.background_gradient = Some(gradient.clone());
                    }
                    style.background_layers.push(layer);
                }
                // The image list sets the layer count, and the size, position,
                // repeat and origin lists are matched to it wherever they come
                // in the cascade (css-backgrounds-3 §3.1). Those read earlier
                // wrote into the old layers, so they are replayed over the new
                // ones: a class rule's `cover` / `no-repeat` reaches an image
                // the `style` attribute sets later (YT-POSTER-TILED). The
                // shorthand resets them.
                if shorthand {
                    style.background_longhands.note_shorthand(&shorthand_layers);
                } else {
                    style.background_longhands.apply(&mut style.background_layers);
                }
            }
            // `mask-*` and the `-webkit-mask-*` aliases (css-masking-1 §6).
            // A value that does not parse leaves the earlier one.
            _ if rustkit_css::mask::canonical_mask_property(property).is_some() => {
                style.mask.apply(property, value, &parse_gradient);
            }
            "background-size" => {
                style.background_longhands.note(property, value);
                // Can be comma-separated for multiple layers
                // CSS order: first size applies to first (topmost) layer
                // Our array: index 0 is bottommost, last index is topmost
                // So we need to apply in reverse order
                // A list shorter than the layers repeats (CSS Backgrounds 3
                // §3.10); values past the last layer are not used. Until
                // 2026-10-08 a single value reached the top layer only, and
                // one too many overwrote the bottom layer.
                let sizes: Vec<&str> = split_by_comma(value);
                let num_layers = style.background_layers.len();
                for i in 0..num_layers.min(num_layers * sizes.len()) {
                    // Map CSS index to our reversed array: CSS[0] -> layers[n-1]
                    style.background_layers[num_layers - 1 - i].size = parse_background_size(sizes[i % sizes.len()]);
                }
            }
            "background-position" => {
                style.background_longhands.note(property, value);
                // Can be comma-separated for multiple layers
                // Same reversal and repetition as background-size
                let positions: Vec<&str> = split_by_comma(value);
                let num_layers = style.background_layers.len();
                for i in 0..num_layers.min(num_layers * positions.len()) {
                    style.background_layers[num_layers - 1 - i].position =
                        parse_background_position(positions[i % positions.len()]);
                }
            }
            "background-repeat" => {
                style.background_longhands.note(property, value);
                // Can be comma-separated for multiple layers
                // Same reversal and repetition as background-size
                let repeats: Vec<&str> = split_by_comma(value);
                let num_layers = style.background_layers.len();
                for i in 0..num_layers.min(num_layers * repeats.len()) {
                    style.background_layers[num_layers - 1 - i].repeat =
                        parse_background_repeat(repeats[i % repeats.len()]);
                }
            }
            "background-origin" => {
                style.background_longhands.note(property, value);
                // Same reversal and repetition as background-size
                let origins: Vec<&str> = split_by_comma(value);
                let num_layers = style.background_layers.len();
                for i in 0..num_layers.min(num_layers * origins.len()) {
                    style.background_layers[num_layers - 1 - i].origin =
                        parse_background_origin(origins[i % origins.len()]);
                }
            }
            // `font` shorthand (css-fonts-4 §3.9):
            //   [ <style> || <variant> || <weight> || <stretch> ]? <size> [ / <line-height> ]? <family>
            // Never parsed before this: `font: 20px/1 Ahem` set NOTHING, so a
            // page (or every WPT css-text test written with the shorthand)
            // rendered in the inherited 16px fallback face. A shorthand resets
            // every longhand it covers before applying what was given.
            "font" => {
                if let Some(parts) = split_font_shorthand(value) {
                    self.apply_style_property(style, "font-style", "normal");
                    self.apply_style_property(style, "font-weight", "normal");
                    self.apply_style_property(style, "line-height", "normal");
                    for tok in &parts.prefix {
                        match tok.as_str() {
                            "italic" | "oblique" => {
                                self.apply_style_property(style, "font-style", "italic")
                            }
                            "bold" | "bolder" | "lighter" => {
                                self.apply_style_property_with_weight(style, "font-weight", tok, inherited_weight)
                            }
                            t if t.parse::<f32>().is_ok() => {
                                self.apply_style_property_with_weight(style, "font-weight", tok, inherited_weight)
                            }
                            // normal / small-caps / stretch keywords: no
                            // computed representation to set.
                            _ => {}
                        }
                    }
                    self.apply_style_property(style, "font-size", &parts.size);
                    if let Some(lh) = &parts.line_height {
                        self.apply_style_property(style, "line-height", lh);
                    }
                    self.apply_style_property(style, "font-family", &parts.family);
                }
            }
            "font-size" => {
                // Size keywords (css-fonts-4 §2.5): the size from Blink's
                // table, and the keyword kept so a bare `monospace` family
                // takes it from the fixed-font row (apply_fixed_font_default).
                let keyword = match value.trim().to_ascii_lowercase().as_str() {
                    "xx-small" => 1,
                    "x-small" => 2,
                    "small" => 3,
                    "medium" => 4,
                    "large" => 5,
                    "x-large" => 6,
                    "xx-large" => 7,
                    "xxx-large" => 8,
                    _ => 0,
                };
                if keyword > 0 {
                    style.set_font_size_keyword(keyword);
                } else if value.trim().eq_ignore_ascii_case("smaller") {
                    // Blink: x 1/1.2 and x 1.2 of the parent, keyword cleared.
                    style.set_font_size_length(rustkit_css::Length::Em(1.0 / 1.2));
                } else if value.trim().eq_ignore_ascii_case("larger") {
                    style.set_font_size_length(rustkit_css::Length::Em(1.2));
                } else if let Some(length) = parse_length(value) {
                    style.set_font_size_length(length);
                }
            }
            "font-weight" => {
                // css-fonts-4 §2.2: keywords, any <number> in [1,1000], and the
                // lighter/bolder relative table. The shorthand resets
                // style.font_weight before its prefix is applied.
                let inherited = inherited_weight.0;
                let resolved = match value {
                    "normal" => Some(400),
                    "bold" => Some(700),
                    "bolder" => Some(match inherited {
                        0..=349 => 400,
                        350..=549 => 700,
                        550..=899 => 900,
                        _ => inherited, // ≥900: already at the top of the table
                    }),
                    "lighter" => Some(match inherited {
                        0..=99 => inherited, // <100: already at the bottom
                        100..=549 => 100,
                        550..=749 => 400,
                        _ => 700,
                    }),
                    _ => value.parse::<f32>().ok().and_then(|n| {
                        (1.0..=1000.0).contains(&n).then_some(n.round() as u16)
                    }),
                };
                if let Some(w) = resolved {
                    style.font_weight = rustkit_css::FontWeight(w);
                }
            }
            "font-family" => {
                // Each family on its own (`parse_font_family_list`): a quoted generic keeps its
                // quotes, so `is_generic_monospace` and the chain do not take "monospace" (a family
                // name, #1053 R1; CfT 148 sizes it 16px) for the generic.
                style.font_family = parse_font_family_list(value);
            }
            "font-style" => {
                if value == "italic" {
                    style.font_style = rustkit_css::FontStyle::Italic;
                } else if value == "normal" {
                    style.font_style = rustkit_css::FontStyle::Normal;
                }
            }
            "line-height" => {
                // CSS line-height can be:
                // - "normal" (use font metrics)
                // - a unitless number (multiplier of font-size)
                // - a length with units (absolute value)
                // - a percentage (of font-size, treated as multiplier)
                if value == "normal" {
                    style.line_height = rustkit_css::LineHeight::Normal;
                } else if let Ok(lh) = value.parse::<f32>() {
                    // Unitless number - multiplier
                    style.line_height = rustkit_css::LineHeight::Number(lh);
                } else if let Some(length) = parse_length(value) {
                    match length {
                        // Absolute pixel value
                        rustkit_css::Length::Px(px) => {
                            style.line_height = rustkit_css::LineHeight::Px(px);
                        }
                        // Em is relative to font-size, so treat as multiplier
                        rustkit_css::Length::Em(em) => {
                            style.line_height = rustkit_css::LineHeight::Number(em);
                        }
                        // Percentage is relative to font-size, treat as multiplier
                        rustkit_css::Length::Percent(pct) => {
                            style.line_height = rustkit_css::LineHeight::Number(pct / 100.0);
                        }
                        // Rem - convert to multiplier (assuming 16px root font)
                        rustkit_css::Length::Rem(rem) => {
                            // This is approximate - ideally we'd track actual root font size
                            style.line_height = rustkit_css::LineHeight::Px(rem * rustkit_css::root_font_px());
                        }
                        _ => {}
                    }
                }
            }
            "margin" => {
                // Shorthand: margin can have 1-4 values
                if let Some((t, r, b, l)) = parse_shorthand_4(value) {
                    style.margin_top = t;
                    style.margin_right = r;
                    style.margin_bottom = b;
                    style.margin_left = l;
                }
            }
            "margin-top" => {
                if let Some(length) = parse_length(value) {
                    style.margin_top = length;
                }
            }
            "margin-right" => {
                if let Some(length) = parse_length(value) {
                    style.margin_right = length;
                }
            }
            "margin-bottom" => {
                if let Some(length) = parse_length(value) {
                    style.margin_bottom = length;
                }
            }
            "margin-left" => {
                if let Some(length) = parse_length(value) {
                    style.margin_left = length;
                }
            }
            "padding" => {
                // Shorthand: padding can have 1-4 values
                if let Some((t, r, b, l)) = parse_shorthand_4(value) {
                    style.padding_top = t;
                    style.padding_right = r;
                    style.padding_bottom = b;
                    style.padding_left = l;
                }
            }
            "padding-top" => {
                if let Some(length) = parse_length(value) {
                    style.padding_top = length;
                }
            }
            "padding-right" => {
                if let Some(length) = parse_length(value) {
                    style.padding_right = length;
                }
            }
            "padding-bottom" => {
                if let Some(length) = parse_length(value) {
                    style.padding_bottom = length;
                }
            }
            "padding-left" => {
                if let Some(length) = parse_length(value) {
                    style.padding_left = length;
                }
            }
            "border" => {
                // Shorthand: <width> || <style> || <color> — the old code fed the
                // whole value to parse_length, so `border: 2px solid #333` was
                // silently dropped and only a bare `border: 2px` ever applied.
                if let Some((width, color)) = parse_border_shorthand(value) {
                    note_border_style(BORDER_SIDES_ALL);
                    let border_style = border_style_keyword(value);
                    style.border_top_style = border_style;
                    style.border_right_style = border_style;
                    style.border_bottom_style = border_style;
                    style.border_left_style = border_style;
                    style.border_top_width = width.clone();
                    style.border_right_width = width.clone();
                    style.border_bottom_width = width.clone();
                    style.border_left_width = width;
                    if let Some(color) = color {
                        style.border_top_color = color;
                        style.border_right_color = color;
                        style.border_bottom_color = color;
                        style.border_left_color = color;
                    }
                }
            }
            "outline" => {
                if let Some(parsed) = parse_outline_shorthand(value) {
                    style.outline = rustkit_css::Outline { offset: style.outline.offset.clone(), ..parsed };
                }
            }
            "outline-style" => {
                if let Some(s) = rustkit_css::OutlineStyle::from_keyword(&value.to_ascii_lowercase()) {
                    style.outline.style = s;
                }
            }
            "outline-width" => {
                if let Some(width) = rustkit_css::Outline::parse_width(&value.to_ascii_lowercase()) {
                    style.outline.width = Some(width);
                }
            }
            "outline-color" => {
                if let Some(color) = parse_outline_color(&value.to_ascii_lowercase()) {
                    style.outline.color = color;
                }
            }
            "outline-offset" => {
                if let Some(offset) = rustkit_css::Outline::parse_offset(&value.to_ascii_lowercase()) {
                    style.outline.offset = offset;
                }
            }
            "border-style" => {
                // 1–4 keywords, standard sides expansion. `none`/`hidden`
                // widths are zeroed after the cascade (zero_width_of_borderless_sides).
                let styles: Vec<rustkit_css::BorderStyle> = value
                    .split_whitespace()
                    .filter_map(rustkit_css::BorderStyle::from_keyword)
                    .collect();
                let (t, r, b, l) = match styles[..] {
                    [a] => (a, a, a, a),
                    [a, b] => (a, b, a, b),
                    [a, b, c] => (a, b, c, b),
                    [a, b, c, d] => (a, b, c, d),
                    _ => return,
                };
                note_border_style(BORDER_SIDES_ALL);
                style.border_top_style = t;
                style.border_right_style = r;
                style.border_bottom_style = b;
                style.border_left_style = l;
                medium_if_unset(&mut style.border_top_width, t);
                medium_if_unset(&mut style.border_right_width, r);
                medium_if_unset(&mut style.border_bottom_width, b);
                medium_if_unset(&mut style.border_left_width, l);
            }
            "border-top-style" | "border-right-style" | "border-bottom-style"
            | "border-left-style" => {
                if let Some(s) = rustkit_css::BorderStyle::from_keyword(value.trim()) {
                    let (side_style, width) = match property {
                        "border-top-style" => (&mut style.border_top_style, &mut style.border_top_width),
                        "border-right-style" => (&mut style.border_right_style, &mut style.border_right_width),
                        "border-bottom-style" => (&mut style.border_bottom_style, &mut style.border_bottom_width),
                        _ => (&mut style.border_left_style, &mut style.border_left_width),
                    };
                    note_border_style(border_side_bit(property));
                    *side_style = s;
                    medium_if_unset(width, s);
                }
            }
            "border-width" => {
                // 1–4 widths (lengths or thin/medium/thick), standard sides expansion
                if let Some((t, r, b, l)) = parse_border_widths(value) {
                    style.border_top_width = t;
                    style.border_right_width = r;
                    style.border_bottom_width = b;
                    style.border_left_width = l;
                }
            }
            "border-top" | "border-right" | "border-bottom" | "border-left" => {
                if let Some((width, color)) = parse_border_shorthand(value) {
                    note_border_style(border_side_bit(property));
                    let side_style = border_style_keyword(value);
                    let (st, w, c) = match property {
                        "border-top" => (&mut style.border_top_style, &mut style.border_top_width, &mut style.border_top_color),
                        "border-right" => (&mut style.border_right_style, &mut style.border_right_width, &mut style.border_right_color),
                        "border-bottom" => (&mut style.border_bottom_style, &mut style.border_bottom_width, &mut style.border_bottom_color),
                        _ => (&mut style.border_left_style, &mut style.border_left_width, &mut style.border_left_color),
                    };
                    *st = side_style;
                    *w = width;
                    if let Some(color) = color {
                        *c = color;
                    }
                }
            }
            "border-color" => {
                if let Some(color) = parse_color(value) {
                    style.border_top_color = color;
                    style.border_right_color = color;
                    style.border_bottom_color = color;
                    style.border_left_color = color;
                }
            }
            "display" => {
                if value.trim().eq_ignore_ascii_case("contents") {
                    style.display = rustkit_css::Display::Contents;
                    style.display_modifier = rustkit_css::DisplayModifier::None;
                    style.webkit_box = None;
                    style.display_contents_declared = true;
                } else if let Some(inline) = rustkit_css::parse_webkit_box_display(value) {
                    style.webkit_box = Some(inline);
                    style.display_modifier = rustkit_css::DisplayModifier::None;
                    style.display_contents_declared = false;
                } else if let Some((display, modifier)) = rustkit_css::parse_display_modifier(value) {
                    style.display = display;
                    style.display_modifier = modifier;
                    style.webkit_box = None;
                    style.display_contents_declared = false;
                }
            }
            // css-overflow-4 §4.2's legacy line clamp; see
            // `ComputedStyle::line_clamp`.
            "-webkit-box-orient" => match value.to_ascii_lowercase().as_str() {
                "vertical" | "block-axis" => style.webkit_box_orient_vertical = true,
                "horizontal" | "inline-axis" => style.webkit_box_orient_vertical = false,
                _ => {}
            },
            "-webkit-line-clamp" => {
                if let Some(clamp) = rustkit_css::parse_webkit_line_clamp(value) {
                    style.webkit_line_clamp = clamp;
                }
            }
            "container-type" => {
                if let Some(kind) = rustkit_css::parse_container_type(value) {
                    style.container_type = kind;
                }
            }
            "container-name" => {
                if let Some(names) = rustkit_css::parse_container_name(value) {
                    style.container_name = names;
                }
            }
            "container" => {
                if let Some((names, kind)) = rustkit_css::parse_container(value) {
                    style.container_name = names;
                    style.container_type = kind;
                }
            }
            // Flexbox properties
            "flex-grow" => {
                if let Ok(grow) = value.parse::<f32>() {
                    style.flex_grow = grow;
                }
            }
            "flex-shrink" => {
                if let Ok(shrink) = value.parse::<f32>() {
                    style.flex_shrink = shrink;
                }
            }
            "flex-basis" => {
                // A value parse_flex_basis can't place (it answers Auto for
                // anything but an explicit `auto`) leaves the basis as it was.
                let v = value.trim();
                match parse_flex_basis(v) {
                    rustkit_css::FlexBasis::Auto if !v.eq_ignore_ascii_case("auto") => {}
                    basis => style.flex_basis = basis,
                }
            }
            "flex" => {
                // Invalid is dropped whole (css-syntax-3 §8): `flex: 1 junk`
                // keeps the earlier declaration.
                if let Some((grow, shrink, basis)) = parse_flex_shorthand(value) {
                    style.flex_grow = grow;
                    style.flex_shrink = shrink;
                    style.flex_basis = basis;
                }
            }
            "flex-direction" => {
                style.flex_direction = match value.trim() {
                    "row" => rustkit_css::FlexDirection::Row,
                    "row-reverse" => rustkit_css::FlexDirection::RowReverse,
                    "column" => rustkit_css::FlexDirection::Column,
                    "column-reverse" => rustkit_css::FlexDirection::ColumnReverse,
                    _ => rustkit_css::FlexDirection::Row,
                };
            }
            "flex-wrap" => {
                style.flex_wrap = match value.trim() {
                    "nowrap" => rustkit_css::FlexWrap::NoWrap,
                    "wrap" => rustkit_css::FlexWrap::Wrap,
                    "wrap-reverse" => rustkit_css::FlexWrap::WrapReverse,
                    _ => rustkit_css::FlexWrap::NoWrap,
                };
            }
            "justify-content" => {
                // `unsafe` prefixes a position (the positions are unsafe already); `safe X` keeps
                // the start, which is where it falls back on overflow (there is no safe value yet:
                // CH2.B19b). `left`/`right` place as start/end here (no writing modes). A CSS-wide
                // keyword is the initial `normal`; anything else is invalid and dropped, so an
                // earlier value (or the default) stays: falling back to `flex-start` turned off
                // the auto-track stretch (#1805 R1).
                let value = value.trim();
                let value = if value.split_whitespace().next() == Some("safe") { "start" } else { justify_keyword(value) };
                let parsed = match value {
                    "normal" | "stretch" | "initial" | "unset" | "revert" | "revert-layer" => Some(rustkit_css::JustifyContent::Normal),
                    "flex-start" | "start" | "left" => Some(rustkit_css::JustifyContent::FlexStart),
                    "flex-end" | "end" | "right" => Some(rustkit_css::JustifyContent::FlexEnd),
                    "center" => Some(rustkit_css::JustifyContent::Center),
                    "space-between" => Some(rustkit_css::JustifyContent::SpaceBetween),
                    "space-around" => Some(rustkit_css::JustifyContent::SpaceAround),
                    "space-evenly" => Some(rustkit_css::JustifyContent::SpaceEvenly),
                    _ => None,
                };
                if let Some(parsed) = parsed {
                    style.justify_content = parsed;
                }
            }
            "align-items" => {
                style.align_items = match value.trim() {
                    "flex-start" | "start" => rustkit_css::AlignItems::FlexStart,
                    "flex-end" | "end" => rustkit_css::AlignItems::FlexEnd,
                    "center" => rustkit_css::AlignItems::Center,
                    "baseline" => rustkit_css::AlignItems::Baseline,
                    "stretch" => rustkit_css::AlignItems::Stretch,
                    _ => rustkit_css::AlignItems::Stretch,
                };
            }
            // css-align-3 shorthands: `<block-axis value> <inline-axis value>?`,
            // one value setting both. None of the three was parsed, so
            // `display: grid; place-items: center`, the usual way to centre
            // a box, left its items stretched at the cell's top left.
            "place-items" => {
                let (block, inline) = place_pair(value);
                self.apply_style_property(style, "align-items", block);
                self.apply_style_property(style, "justify-items", inline);
            }
            "place-self" => {
                let (block, inline) = place_pair(value);
                self.apply_style_property(style, "align-self", block);
                self.apply_style_property(style, "justify-self", inline);
            }
            "place-content" => {
                let (block, inline) = place_pair(value);
                self.apply_style_property(style, "align-content", block);
                self.apply_style_property(style, "justify-content", inline);
            }
            // Grid's inline-axis alignment. Neither property was parsed, so
            // every grid item stretched across its cell whatever the page
            // asked for (google's centred logo sat at the cell's left edge).
            // `safe`/`unsafe` only change overflow behaviour; `normal` on a
            // grid item behaves as `stretch`; `legacy` is treated as `normal`.
            "justify-items" => {
                style.justify_items = match justify_keyword(value) {
                    "start" | "flex-start" | "self-start" | "left" => rustkit_css::JustifyItems::Start,
                    "end" | "flex-end" | "self-end" | "right" => rustkit_css::JustifyItems::End,
                    "center" => rustkit_css::JustifyItems::Center,
                    _ => rustkit_css::JustifyItems::Stretch,
                };
            }
            "justify-self" => {
                style.justify_self = match justify_keyword(value) {
                    "start" | "flex-start" | "self-start" | "left" => rustkit_css::JustifySelf::Start,
                    "end" | "flex-end" | "self-end" | "right" => rustkit_css::JustifySelf::End,
                    "center" => rustkit_css::JustifySelf::Center,
                    "stretch" => rustkit_css::JustifySelf::Stretch,
                    _ => rustkit_css::JustifySelf::Auto,
                };
            }
            "align-content" => {
                style.align_content = match value.trim() {
                    "flex-start" | "start" => rustkit_css::AlignContent::FlexStart,
                    "flex-end" | "end" => rustkit_css::AlignContent::FlexEnd,
                    "center" => rustkit_css::AlignContent::Center,
                    "space-between" => rustkit_css::AlignContent::SpaceBetween,
                    "space-around" => rustkit_css::AlignContent::SpaceAround,
                    "space-evenly" => rustkit_css::AlignContent::SpaceEvenly,
                    "stretch" => rustkit_css::AlignContent::Stretch,
                    _ => rustkit_css::AlignContent::Stretch,
                };
            }
            "align-self" => {
                style.align_self = match value.trim() {
                    "auto" => rustkit_css::AlignSelf::Auto,
                    "flex-start" | "start" => rustkit_css::AlignSelf::FlexStart,
                    "flex-end" | "end" => rustkit_css::AlignSelf::FlexEnd,
                    "center" => rustkit_css::AlignSelf::Center,
                    "baseline" => rustkit_css::AlignSelf::Baseline,
                    "stretch" => rustkit_css::AlignSelf::Stretch,
                    _ => rustkit_css::AlignSelf::Auto,
                };
            }
            "gap" | "grid-gap" => {
                // `<row-gap> <column-gap>?`: one value sets both. Split at
                // top-level whitespace so a calc() stays one value; any part
                // that is no length makes the whole declaration invalid. A
                // gap is a non-negative length: `parse_length` also takes a
                // negative one and a bare number as px, which CSS rejects
                // (a unitless zero is the one unitless length).
                let gap_length = |part: &str| {
                    let bare_number = part.parse::<f32>().is_ok_and(|v| v != 0.0);
                    (!part.starts_with('-') && !bare_number)
                        .then(|| parse_gap_length(part))
                        .flatten()
                };
                let parts: Vec<_> = split_top_level_whitespace(value)
                    .into_iter()
                    .map(gap_length)
                    .collect();
                match parts.as_slice() {
                    [Some(both)] => {
                        style.row_gap = both.clone();
                        style.column_gap = both.clone();
                    }
                    [Some(row), Some(column)] => {
                        style.row_gap = row.clone();
                        style.column_gap = column.clone();
                    }
                    _ => {}
                }
            }
            "row-gap" => {
                if let Some(length) = parse_gap_length(value) {
                    style.row_gap = length;
                }
            }
            "column-gap" => {
                if let Some(length) = parse_gap_length(value) {
                    style.column_gap = length;
                }
            }
            "column-count" => match value.trim() {
                "auto" => style.column_count = None,
                v => {
                    if let Some(n) = v.parse::<u32>().ok().filter(|n| *n >= 1) {
                        style.column_count = Some(n);
                    }
                }
            },
            "order" => {
                if let Ok(order) = value.parse::<i32>() {
                    style.order = order;
                }
            }
            "aspect-ratio" => {
                // Parse aspect-ratio: width / height or auto
                // `auto` resets an earlier ratio. A degenerate ratio (`0`,
                // `0/1`, `1/0`) is valid and behaves as `auto`; a negative
                // number makes the declaration invalid (it changes nothing).
                // `auto && <ratio>` (either order) keeps the ratio for a
                // non-replaced box: `width: 160px; aspect-ratio: auto 16/9`
                // is 160x90 in Chromium 143, and was dropped whole here.
                let value = value.trim();
                let (has_auto, ratio_text) = if let Some(r) = value
                    .strip_prefix("auto")
                    .filter(|r| r.starts_with(char::is_whitespace))
                {
                    (true, r.trim())
                } else if let Some(r) = value
                    .strip_suffix("auto")
                    .filter(|r| r.ends_with(char::is_whitespace))
                {
                    (true, r.trim())
                } else {
                    (false, value)
                };
                let (w, h) = match ratio_text.split_once('/') {
                    Some((w, h)) => (w.trim().parse::<f32>(), h.trim().parse::<f32>()),
                    None => (ratio_text.parse::<f32>(), Ok(1.0)),
                };
                if value == "auto" {
                    style.aspect_ratio = None;
                    style.aspect_ratio_auto = false;
                } else if let (Ok(w), Ok(h)) = (w, h) {
                    if w >= 0.0 && h >= 0.0 {
                        let ratio = w / h;
                        style.aspect_ratio = (ratio.is_finite() && ratio > 0.0).then_some(ratio);
                        style.aspect_ratio_auto = has_auto;
                    }
                }
            }
            "border-spacing" => {
                // CSS 2.1 §17.6.1. Lengths are absolute at computed-value
                // time; `em` takes the font size as cascaded so far.
                if let Some((h, v)) = rustkit_css::parse_border_spacing(value) {
                    let font = match style.font_size {
                        rustkit_css::Length::Px(px) => px,
                        _ => 16.0,
                    };
                    style.border_spacing = (h.to_px(font, rustkit_css::root_font_px(), 0.0), v.to_px(font, rustkit_css::root_font_px(), 0.0));
                }
            }
            "border-collapse" => match value.trim().to_ascii_lowercase().as_str() {
                "separate" => style.border_collapse = rustkit_css::BorderCollapse::Separate,
                "collapse" => style.border_collapse = rustkit_css::BorderCollapse::Collapse,
                _ => {}
            },
            "vertical-align" => {
                // Sixth parsed-but-never-applied property found this week
                // (text-align, background-clip, inheritance, bold system
                // font, control font — now this). Slice C reads Baseline
                // and Middle; other values parse and fall through to
                // baseline behavior at layout (documented subset).
                style.vertical_align = match value.trim() {
                    "middle" => rustkit_css::VerticalAlign::Middle,
                    "top" => rustkit_css::VerticalAlign::Top,
                    "bottom" => rustkit_css::VerticalAlign::Bottom,
                    "text-top" => rustkit_css::VerticalAlign::TextTop,
                    "text-bottom" => rustkit_css::VerticalAlign::TextBottom,
                    "sub" => rustkit_css::VerticalAlign::Sub,
                    "super" => rustkit_css::VerticalAlign::Super,
                    _ => rustkit_css::VerticalAlign::Baseline,
                };
            }
            "text-align" => {
                // Never applied until 2026-07-10: this arm silently dropped
                // the declaration, so every `text-align: center/right` on
                // every fixture was a no-op — centered headlines painted
                // left-aligned and the alignment machinery in rustkit-layout
                // only ever saw the Left default.
                style.text_align = match value.trim() {
                    "center" => rustkit_css::TextAlign::Center,
                    "right" | "end" => rustkit_css::TextAlign::Right,
                    "justify" => rustkit_css::TextAlign::Justify,
                    _ => rustkit_css::TextAlign::Left,
                };
            }
            "border-radius" => {
                // 1–4 values in box order: top-left, top-right,
                // bottom-right, bottom-left (CSS Backgrounds 3 §5.1). Only
                // the one-value form used to parse; `8px 8px 0 0` (the
                // top-rounded card/tab idiom) failed parse_length and the
                // whole declaration was dropped, leaving square corners.
                // `h / v` gives each corner a horizontal and a vertical
                // radius, each side of the slash expanded by the same 1–4
                // rule.
                if let Some([tl, tr, br, bl]) = parse_border_radius_shorthand(value) {
                    style.border_top_left_radius = tl;
                    style.border_top_right_radius = tr;
                    style.border_bottom_right_radius = br;
                    style.border_bottom_left_radius = bl;
                }
            }
            // The flow-relative names map onto the physical corners of a
            // horizontal-tb, left-to-right box (css-logical-1 §4.5); other
            // writing modes are not mapped.
            "border-top-left-radius"
            | "border-start-start-radius"
            | "border-top-right-radius"
            | "border-start-end-radius"
            | "border-bottom-right-radius"
            | "border-end-end-radius"
            | "border-bottom-left-radius"
            | "border-end-start-radius" => {
                if let Some(corner) = parse_corner_radius(value) {
                    match property {
                        "border-top-left-radius" | "border-start-start-radius" => {
                            style.border_top_left_radius = corner;
                        }
                        "border-top-right-radius" | "border-start-end-radius" => {
                            style.border_top_right_radius = corner;
                        }
                        "border-bottom-right-radius" | "border-end-end-radius" => {
                            style.border_bottom_right_radius = corner;
                        }
                        _ => style.border_bottom_left_radius = corner,
                    }
                }
            }
            "box-shadow" => {
                // A declaration is the whole list (css-backgrounds-3 §7.1):
                // `none` empties it, a comma list is that many shadows in
                // its order (the first on top), and one shadow that does not
                // read drops the declaration. Until CSS-TRANS D every
                // matching declaration was appended and a comma list read as
                // one shadow, so `#h.on{box-shadow:B}` painted A and B and a
                // transition never saw a change.
                // `revert` (and `revert-layer` reaching here, outside a
                // layer) rolls back to the UA sheet, which has no shadow.
                let value = value.trim();
                if value.eq_ignore_ascii_case("none")
                    || value.eq_ignore_ascii_case("revert")
                    || value.eq_ignore_ascii_case("revert-layer")
                {
                    style.box_shadows.clear();
                } else if let Some(list) = split_by_comma(value)
                    .into_iter()
                    .map(parse_box_shadow)
                    .collect::<Option<Vec<_>>>()
                {
                    style.box_shadows = list;
                }
            }
            "width" => {
                let length = parse_size_length(value);
                container_query::note_width_value(style, 1, length.is_some(), value);
                if let Some(length) = length {
                    style.width = length;
                    style.size_declared[0] = true;
                }
            }
            "writing-mode" | "-webkit-writing-mode" => {
                style.writing_mode_declared = !value.eq_ignore_ascii_case("horizontal-tb");
            }
            "columns" | "column-width" => {
                style.columns_declared = !value
                    .split_whitespace()
                    .all(|part| part.eq_ignore_ascii_case("auto"));
            }
            "height" => {
                if let Some(length) = parse_size_length(value) {
                    style.height = length;
                    style.size_declared[1] = true;
                }
            }
            "min-width" => {
                let length = parse_size_length(value);
                container_query::note_width_value(style, 2, length.is_some(), value);
                if let Some(length) = length {
                    style.min_width = length;
                }
            }
            "min-height" => {
                if let Some(length) = parse_size_length(value) {
                    style.min_height = length;
                }
            }
            // `none` (no limit) is `Length::Auto` here; it was not parsed,
            // so an earlier limit stayed (#782 R2).
            "max-width" => {
                let length = if value.eq_ignore_ascii_case("none") {
                    Some(rustkit_css::Length::Auto)
                } else {
                    parse_size_length(value)
                };
                container_query::note_width_value(style, 4, length.is_some(), value);
                if let Some(length) = length {
                    style.max_width = length;
                }
            }
            "max-height" => {
                let length = if value.eq_ignore_ascii_case("none") {
                    Some(rustkit_css::Length::Auto)
                } else {
                    parse_size_length(value)
                };
                if let Some(length) = length {
                    style.max_height = length;
                }
            }
            "opacity" => {
                if let Some(opacity) = rustkit_css::parse_opacity(value) {
                    style.opacity = opacity;
                }
            }
            "clip-path" | "-webkit-clip-path" => {
                let value = value.trim();
                style.clip_path = if value.eq_ignore_ascii_case("none") {
                    String::new()
                } else {
                    value.to_string()
                };
            }
            "clip" => {
                if let Some(clip) = rustkit_css::parse_clip(value) {
                    style.clip = clip;
                }
            }
            "filter" | "-webkit-filter" => {
                let value = value.trim().to_ascii_lowercase();
                style.filter = if value == "none" { String::new() } else { value };
            }
            "will-change" => {
                if let Some(holds) = will_change_holds_fixed(value) {
                    style.will_change_holds_fixed = holds;
                    set_stacks(style, rustkit_css::STACKS_WILL_CHANGE, will_change_stacks(value));
                }
            }
            "backdrop-filter" => {
                // A list the paint reads, or nothing: an invalid value
                // leaves the earlier declaration (Filter Effects 2 §3).
                let value = value.trim().to_ascii_lowercase();
                if rustkit_layout::filter_steps(&value, 16.0, 16.0).is_some() {
                    let none = value == "none";
                    style.backdrop_filter = if none { String::new() } else { value };
                    set_stacks(style, rustkit_css::STACKS_BACKDROP, !none);
                }
            }
            "isolation" | "mix-blend-mode" | "perspective" | "transform-style"
            | "content-visibility" | "view-transition-name" => {
                if let Some((bit, on)) = stacks_declaration(property, value) {
                    set_stacks(style, bit, on);
                }
            }
            "contain" => {
                if let Some(holds) = contain_holds_fixed(value) {
                    style.contain_holds_fixed = holds;
                }
            }
            "object-fit" => {
                // Layout and paint already honour every keyword; only this
                // arm was missing, so every `object-fit: cover` painted as
                // `fill` (stretched). An invalid value is ignored.
                let keyword = value.trim().to_ascii_lowercase();
                if matches!(
                    keyword.as_str(),
                    "fill" | "contain" | "cover" | "none" | "scale-down"
                ) {
                    style.object_fit = keyword;
                }
            }
            "object-position" => {
                (style.object_position, style.object_position_offset) =
                    parse_object_position(value);
            }
            "position" => {
                style.position = match value.trim() {
                    "static" => rustkit_css::Position::Static,
                    "relative" => rustkit_css::Position::Relative,
                    "absolute" => rustkit_css::Position::Absolute,
                    "fixed" => rustkit_css::Position::Fixed,
                    "sticky" => rustkit_css::Position::Sticky,
                    _ => rustkit_css::Position::Static,
                };
            }
            // Logical values resolve for horizontal LTR text.
            // An invalid value is ignored.
            "float" => {
                match value.trim().to_ascii_lowercase().as_str() {
                    "none" => style.float = rustkit_css::Float::None,
                    "left" | "inline-start" => style.float = rustkit_css::Float::Left,
                    "right" | "inline-end" => style.float = rustkit_css::Float::Right,
                    _ => {}
                }
            }
            "clear" => {
                match value.trim().to_ascii_lowercase().as_str() {
                    "none" => style.clear = rustkit_css::Clear::None,
                    "left" | "inline-start" => style.clear = rustkit_css::Clear::Left,
                    "right" | "inline-end" => style.clear = rustkit_css::Clear::Right,
                    "both" => style.clear = rustkit_css::Clear::Both,
                    _ => {}
                }
            }
            "visibility" => {
                // Before this arm, `visibility: hidden` painted: closed menus,
                // dialogs and skip links showed on nearly every site.
                match value.trim().to_ascii_lowercase().as_str() {
                    "visible" => style.visibility = rustkit_css::Visibility::Visible,
                    "hidden" => style.visibility = rustkit_css::Visibility::Hidden,
                    "collapse" => style.visibility = rustkit_css::Visibility::Collapse,
                    _ => {}
                }
            }
            // CH2.E4: the keyword after any `url()` images.
            "cursor" => {
                if let Some(cursor) = rustkit_css::Cursor::parse(value) {
                    style.cursor = cursor;
                }
            }
            "pointer-events" => {
                // `none` or not: the other values are SVG's ways of
                // saying which painted part of a shape is a target.
                match value.trim().to_ascii_lowercase().as_str() {
                    "none" => style.pointer_events = rustkit_css::PointerEvents::None,
                    "auto" | "visiblepainted" | "visiblefill" | "visiblestroke" | "visible" | "painted"
                    | "fill" | "stroke" | "bounding-box" | "all" => {
                        style.pointer_events = rustkit_css::PointerEvents::Auto
                    }
                    _ => {}
                }
            }
            "top" => {
                if let Some(length) = parse_length(value) {
                    style.top = Some(length);
                }
            }
            "right" => {
                if let Some(length) = parse_length(value) {
                    style.right = Some(length);
                }
            }
            "bottom" => {
                if let Some(length) = parse_length(value) {
                    style.bottom = Some(length);
                }
            }
            "left" => {
                if let Some(length) = parse_length(value) {
                    style.left = Some(length);
                }
            }
            "inset" => {
                // Shorthand: inset: top right bottom left (or 1-4 values)
                let parts: Vec<&str> = value.split_whitespace().collect();
                match parts.len() {
                    1 => {
                        if let Some(length) = parse_length(parts[0]) {
                            style.top = Some(length.clone());
                            style.right = Some(length.clone());
                            style.bottom = Some(length.clone());
                            style.left = Some(length);
                        }
                    }
                    2 => {
                        if let (Some(tb), Some(lr)) =
                            (parse_length(parts[0]), parse_length(parts[1]))
                        {
                            style.top = Some(tb.clone());
                            style.bottom = Some(tb);
                            style.right = Some(lr.clone());
                            style.left = Some(lr);
                        }
                    }
                    4 => {
                        if let (Some(t), Some(r), Some(b), Some(l)) = (
                            parse_length(parts[0]),
                            parse_length(parts[1]),
                            parse_length(parts[2]),
                            parse_length(parts[3]),
                        ) {
                            style.top = Some(t);
                            style.right = Some(r);
                            style.bottom = Some(b);
                            style.left = Some(l);
                        }
                    }
                    _ => {}
                }
            }
            "overflow" => {
                style.overflow_x = parse_overflow(value);
                style.overflow_y = parse_overflow(value);
            }
            "overflow-x" => {
                style.overflow_x = parse_overflow(value);
            }
            "overflow-y" => {
                style.overflow_y = parse_overflow(value);
            }
            // css-scrollbars-1 (CH2.E7). An invalid value is dropped.
            "scrollbar-width" => {
                if let Some(width) = rustkit_css::parse_scrollbar_width(value) {
                    style.scrollbar_width = width;
                }
            }
            "scrollbar-color" => {
                if let Some(colors) = rustkit_css::parse_scrollbar_color(value) {
                    style.scrollbar_color = colors;
                }
            }
            // css-overflow-3 §5.1. Not inherited (a block owns its line
            // boxes). The two-value form and `<string>` fallback are
            // unparsed: `ellipsis` anywhere in the value is the ellipsis.
            "-webkit-font-smoothing" | "font-smooth" => {
                let v = value.trim().to_ascii_lowercase();
                style.font_smoothing = match v.as_str() {
                    "antialiased" | "grayscale" => rustkit_css::FontSmoothing::Antialiased,
                    "none" | "never" => rustkit_css::FontSmoothing::None,
                    "subpixel-antialiased" | "always" => rustkit_css::FontSmoothing::SubpixelAntialiased,
                    _ => rustkit_css::FontSmoothing::Auto,
                };
            }
            "text-rendering" => {
                style.text_rendering_geometric_precision =
                    value.trim().eq_ignore_ascii_case("geometricprecision");
            }
            "appearance" | "-webkit-appearance" => {
                style.appearance = if value.trim().eq_ignore_ascii_case("none") {
                    rustkit_css::Appearance::None
                } else {
                    rustkit_css::Appearance::Auto
                };
            }
            "text-overflow" => {
                style.text_overflow = if value
                    .split_whitespace()
                    .any(|v| v.eq_ignore_ascii_case("ellipsis"))
                {
                    rustkit_css::TextOverflow::Ellipsis
                } else {
                    rustkit_css::TextOverflow::Clip
                };
            }
            "z-index" => {
                if let Ok(z) = value.trim().parse::<i32>() {
                    style.z_index = z;
                    style.z_index_declared = true;
                } else if value.trim().eq_ignore_ascii_case("auto") {
                    style.z_index = 0;
                    style.z_index_declared = false;
                }
            }
            "text-decoration" | "text-decoration-line" => {
                // `text-decoration` is a shorthand and may carry a colour and
                // a style as well as the line. Only the line is read here; a
                // value naming no line keyword at all (a colour on its own)
                // leaves the existing line alone instead of clearing it
                // (hiwave-windows #64).
                let mut line = rustkit_css::TextDecorationLine::NONE;
                let mut saw_line_keyword = false;
                for part in value.split_whitespace() {
                    match part.to_lowercase().as_str() {
                        "underline" => {
                            line.underline = true;
                            saw_line_keyword = true;
                        }
                        "overline" => {
                            line.overline = true;
                            saw_line_keyword = true;
                        }
                        "line-through" => {
                            line.line_through = true;
                            saw_line_keyword = true;
                        }
                        "none" => {
                            line = rustkit_css::TextDecorationLine::NONE;
                            saw_line_keyword = true;
                        }
                        _ => {}
                    }
                }
                if saw_line_keyword {
                    style.text_decoration_line = line;
                }
            }
            "text-decoration-color" => {
                if let Some(color) = parse_color(value) {
                    style.text_decoration_color = Some(color);
                }
            }
            "text-decoration-style" => {
                style.text_decoration_style = match value.trim().to_lowercase().as_str() {
                    "solid" => rustkit_css::TextDecorationStyle::Solid,
                    "double" => rustkit_css::TextDecorationStyle::Double,
                    "dotted" => rustkit_css::TextDecorationStyle::Dotted,
                    "dashed" => rustkit_css::TextDecorationStyle::Dashed,
                    "wavy" => rustkit_css::TextDecorationStyle::Wavy,
                    _ => rustkit_css::TextDecorationStyle::Solid,
                };
            }
            "letter-spacing" => {
                if let Some(length) = parse_length(value) {
                    style.letter_spacing = length;
                }
            }
            "word-spacing" => {
                if let Some(length) = parse_length(value) {
                    style.word_spacing = length;
                }
            }
            "text-transform" => {
                style.text_transform = match value.trim().to_lowercase().as_str() {
                    "uppercase" => rustkit_css::TextTransform::Uppercase,
                    "lowercase" => rustkit_css::TextTransform::Lowercase,
                    "capitalize" => rustkit_css::TextTransform::Capitalize,
                    _ => rustkit_css::TextTransform::None,
                };
            }
            "white-space" => {
                style.white_space = match value.trim().to_lowercase().as_str() {
                    "pre" => rustkit_css::WhiteSpace::Pre,
                    "nowrap" => rustkit_css::WhiteSpace::Nowrap,
                    "pre-wrap" => rustkit_css::WhiteSpace::PreWrap,
                    "pre-line" => rustkit_css::WhiteSpace::PreLine,
                    // css-text-3 §3: preserved spaces that also wrap and
                    // never hang. Unparsed, it fell to `normal` and the
                    // leading space of WPT word-break-break-all-012's
                    // " XXXXX" collapsed away.
                    "break-spaces" => rustkit_css::WhiteSpace::BreakSpaces,
                    _ => rustkit_css::WhiteSpace::Normal,
                };
            }
            // `word-break` had a full implementation and no producer: the
            // enum, the ComputedStyle field, the CSS->LineBreaker conversion
            // in rustkit-layout and the break-all algorithm in rustkit-text
            // all existed, but no declaration ever set the field, so it was
            // permanently Normal (inherited from a root that never changed).
            // CSS Text 3 §5.2.
            "word-break" => {
                style.word_break = match value.trim().to_lowercase().as_str() {
                    "break-all" => rustkit_css::WordBreak::BreakAll,
                    "keep-all" => rustkit_css::WordBreak::KeepAll,
                    // Legacy alias, per §5.2's note: behaves like
                    // overflow-wrap: anywhere for line breaking, but must
                    // survive a later `overflow-wrap` declaration (WPT
                    // word-break-break-word-overflow-wrap-interactions), so
                    // it computes as its own word-break value instead of
                    // writing overflow_wrap.
                    "break-word" => rustkit_css::WordBreak::BreakWord,
                    _ => rustkit_css::WordBreak::Normal,
                };
            }
            // `overflow-wrap` (and its `word-wrap` legacy alias) had no
            // computed-style representation at all before this. CSS Text 3
            // §5.5.
            "overflow-wrap" | "word-wrap" => {
                style.overflow_wrap = match value.trim().to_lowercase().as_str() {
                    "break-word" => rustkit_css::OverflowWrap::BreakWord,
                    "anywhere" => rustkit_css::OverflowWrap::Anywhere,
                    _ => rustkit_css::OverflowWrap::Normal,
                };
            }
            // `line-break` is the strictness axis (CSS Text 3 §5.3). It used
            // to be written INTO overflow_wrap as Anywhere, which is a
            // different property: overflow-wrap only breaks a word that
            // overflows, so "XX XXX" in a 4ch box still broke at the space
            // ("XX" / "XXX") where `line-break: anywhere` must fill the line
            // ("XX X" / "XX", WPT line-break-anywhere-004). It now computes
            // as its own value; layout maps Anywhere onto break-everywhere
            // opportunities (see rustkit_layout::effective_word_break).
            "line-break" => {
                style.line_break = match value.trim().to_lowercase().as_str() {
                    "anywhere" => rustkit_css::LineBreak::Anywhere,
                    "loose" => rustkit_css::LineBreak::Loose,
                    "normal" => rustkit_css::LineBreak::Normal,
                    "strict" => rustkit_css::LineBreak::Strict,
                    _ => rustkit_css::LineBreak::Auto,
                };
            }
            "border-top-width" => {
                if let Some(length) = parse_border_width(value) {
                    style.border_top_width = length;
                }
            }
            "border-right-width" => {
                if let Some(length) = parse_border_width(value) {
                    style.border_right_width = length;
                }
            }
            "border-bottom-width" => {
                if let Some(length) = parse_border_width(value) {
                    style.border_bottom_width = length;
                }
            }
            "border-left-width" => {
                if let Some(length) = parse_border_width(value) {
                    style.border_left_width = length;
                }
            }
            "border-top-color" => {
                if let Some(color) = parse_color(value) {
                    style.border_top_color = color;
                }
            }
            "border-right-color" => {
                if let Some(color) = parse_color(value) {
                    style.border_right_color = color;
                }
            }
            "border-bottom-color" => {
                if let Some(color) = parse_color(value) {
                    style.border_bottom_color = color;
                }
            }
            "border-left-color" => {
                if let Some(color) = parse_color(value) {
                    style.border_left_color = color;
                }
            }
            // CSS Grid properties
            "grid-template-columns" => {
                if let Some(template) = parse_grid_template(value) {
                    style.grid_template_columns = template;
                }
            }
            "grid-template-rows" => {
                if let Some(template) = parse_grid_template(value) {
                    style.grid_template_rows = template;
                }
            }
            "grid-template-areas" => {
                if value.trim() == "none" {
                    style.grid_template_areas = None;
                } else if let Some(areas) = rustkit_css::GridTemplateAreas::parse(value) {
                    style.grid_template_areas = Some(areas);
                }
            }
            "grid-template" => {
                if let Some((rows, columns, areas)) = parse_grid_template_shorthand(value) {
                    style.grid_template_rows = rows;
                    style.grid_template_columns = columns;
                    style.grid_template_areas = areas;
                }
            }
            "grid-area" => {
                if let Some((row_start, col_start, row_end, col_end)) = parse_grid_area(value) {
                    style.grid_row_start = row_start;
                    style.grid_column_start = col_start;
                    style.grid_row_end = row_end;
                    style.grid_column_end = col_end;
                }
            }
            "grid-column" => {
                // Shorthand: grid-column: start / end
                if let Some((start, end)) = parse_grid_line_shorthand(value) {
                    style.grid_column_start = start;
                    style.grid_column_end = end;
                }
            }
            "grid-column-start" => {
                if let Some(line) = parse_grid_line(value) {
                    style.grid_column_start = line;
                }
            }
            "grid-column-end" => {
                if let Some(line) = parse_grid_line(value) {
                    style.grid_column_end = line;
                }
            }
            "grid-row" => {
                // Shorthand: grid-row: start / end
                if let Some((start, end)) = parse_grid_line_shorthand(value) {
                    style.grid_row_start = start;
                    style.grid_row_end = end;
                }
            }
            "grid-row-start" => {
                if let Some(line) = parse_grid_line(value) {
                    style.grid_row_start = line;
                }
            }
            "grid-row-end" => {
                if let Some(line) = parse_grid_line(value) {
                    style.grid_row_end = line;
                }
            }
            "grid-auto-flow" => {
                style.grid_auto_flow = match value.trim() {
                    "row" => rustkit_css::GridAutoFlow::Row,
                    "column" => rustkit_css::GridAutoFlow::Column,
                    "row dense" | "dense row" => rustkit_css::GridAutoFlow::RowDense,
                    "column dense" | "dense column" => rustkit_css::GridAutoFlow::ColumnDense,
                    "dense" => rustkit_css::GridAutoFlow::RowDense,
                    _ => rustkit_css::GridAutoFlow::Row,
                };
            }
            "grid-auto-columns" => {
                if let Some(size) = parse_track_size(value) {
                    style.grid_auto_columns = size;
                }
            }
            "grid-auto-rows" => {
                if let Some(size) = parse_track_size(value) {
                    style.grid_auto_rows = size;
                }
            }
            // ==================== Transforms ====================
            "transform" => {
                if let Some(transform_list) = parse_transform(value) {
                    style.transform = transform_list;
                }
            }
            "transform-origin" => {
                if let Some(origin) = parse_transform_origin(value) {
                    style.transform_origin = origin;
                }
            }
            // css-transforms-2 §5. Tailwind v4 writes every translate/rotate/
            // scale utility through these, not through `transform`.
            "translate" => {
                if let Some(op) = parse_individual_translate(value) {
                    style.translate = op;
                }
            }
            "rotate" => {
                if let Some(op) = parse_individual_rotate(value) {
                    style.rotate = op;
                }
            }
            "scale" => {
                if let Some(op) = parse_individual_scale(value) {
                    style.scale = op;
                }
            }
            // ==================== Transitions (run by animations.rs) ====================
            "transition" => {
                style.transitions =
                    animations::parse_transition_shorthand(value, parse_time, parse_timing_function);
                animations::sync_transition_scalars(style, value.trim().eq_ignore_ascii_case("none"));
            }
            "transition-property" => {
                animations::set_transition_properties(style, value);
                animations::sync_transition_scalars(style, value.trim().eq_ignore_ascii_case("none"));
            }
            "transition-duration" => {
                let times: Vec<f32> = animations::split_top_level(value, ',')
                    .into_iter()
                    .filter_map(parse_time)
                    .collect();
                animations::set_transition_component(style, times, |item, t| item.duration = t);
                animations::sync_transition_scalars(style, false);
            }
            "transition-timing-function" => {
                let timings: Vec<rustkit_css::TimingFunction> = animations::split_top_level(value, ',')
                    .into_iter()
                    .map(parse_timing_function)
                    .collect();
                animations::set_transition_component(style, timings, |item, t| item.timing = t);
                animations::sync_transition_scalars(style, false);
            }
            "transition-delay" => {
                let times: Vec<f32> = animations::split_top_level(value, ',')
                    .into_iter()
                    .filter_map(parse_time)
                    .collect();
                animations::set_transition_component(style, times, |item, t| item.delay = t);
                animations::sync_transition_scalars(style, false);
            }
            // ==================== Animations (parsed, not executed) ====================
            // ==================== Animations (run by animations.rs) ====================
            "animation" => {
                style.animations =
                    animations::parse_animation_shorthand(value, parse_time, parse_timing_function);
                animations::sync_animation_scalars(style);
            }
            "animation-name" => {
                animations::set_animation_names(style, value);
                animations::sync_animation_scalars(style);
            }
            "animation-duration" => {
                let times: Vec<f32> = animations::split_top_level(value, ',')
                    .into_iter()
                    .filter_map(parse_time)
                    .collect();
                animations::set_animation_component(style, times, |item, t| item.duration = t);
                animations::sync_animation_scalars(style);
            }
            "animation-delay" => {
                let times: Vec<f32> = animations::split_top_level(value, ',')
                    .into_iter()
                    .filter_map(parse_time)
                    .collect();
                animations::set_animation_component(style, times, |item, t| item.delay = t);
                animations::sync_animation_scalars(style);
            }
            "animation-timing-function" => {
                let timings: Vec<rustkit_css::TimingFunction> = animations::split_top_level(value, ',')
                    .into_iter()
                    .map(parse_timing_function)
                    .collect();
                animations::set_animation_component(style, timings, |item, t| item.timing = t);
                animations::sync_animation_scalars(style);
            }
            "animation-iteration-count" => {
                let counts: Vec<rustkit_css::AnimationIterationCount> =
                    animations::split_top_level(value, ',')
                        .into_iter()
                        .filter_map(animations::parse_iteration_count)
                        .collect();
                animations::set_animation_component(style, counts, |item, c| item.iteration_count = c);
                animations::sync_animation_scalars(style);
            }
            "animation-direction" => {
                let directions: Vec<rustkit_css::AnimationDirection> = animations::split_top_level(value, ',')
                    .into_iter()
                    .filter_map(animations::parse_direction)
                    .collect();
                animations::set_animation_component(style, directions, |item, d| item.direction = d);
                animations::sync_animation_scalars(style);
            }
            "animation-fill-mode" => {
                let fills: Vec<rustkit_css::AnimationFillMode> = animations::split_top_level(value, ',')
                    .into_iter()
                    .filter_map(animations::parse_fill_mode)
                    .collect();
                animations::set_animation_component(style, fills, |item, f| item.fill_mode = f);
                animations::sync_animation_scalars(style);
            }
            "animation-play-state" => {
                let states: Vec<rustkit_css::AnimationPlayState> = animations::split_top_level(value, ',')
                    .into_iter()
                    .filter_map(animations::parse_play_state)
                    .collect();
                animations::set_animation_component(style, states, |item, s| item.play_state = s);
                animations::sync_animation_scalars(style);
            }
            // ==================== Box Sizing ====================
            "box-sizing" => {
                style.box_sizing = match value.trim() {
                    "content-box" => rustkit_css::BoxSizing::ContentBox,
                    "border-box" => rustkit_css::BoxSizing::BorderBox,
                    _ => rustkit_css::BoxSizing::ContentBox,
                };
            }
            // ==================== Pseudo-element content ====================
            "content" => {
                let v = value.trim();
                if v == "none" || v == "normal" {
                    style.content = None;
                } else if let Some(text) = rustkit_css::content::content_string(v) {
                    // The value's strings, escapes resolved and joined. It
                    // was the text between the first and last quote as
                    // written, so an icon font's `"\f007"` was five
                    // characters of the fallback font.
                    style.content = Some(text);
                } else if v.contains('(')
                    || matches!(v, "open-quote" | "close-quote" | "no-open-quote" | "no-close-quote")
                {
                    // Valid, and generating nothing here (a limit of
                    // `content_string`): it still replaces a string from a
                    // lower-precedence rule, which used to paint.
                    style.content = None;
                }
            }
            // ==================== Background clip (for gradient text) ====================
            "background-clip" | "-webkit-background-clip" => {
                style.background_clip = match value.trim() {
                    "border-box" => rustkit_css::BackgroundClip::BorderBox,
                    "padding-box" => rustkit_css::BackgroundClip::PaddingBox,
                    "content-box" => rustkit_css::BackgroundClip::ContentBox,
                    "text" => rustkit_css::BackgroundClip::Text,
                    _ => rustkit_css::BackgroundClip::BorderBox,
                };
            }
            "-webkit-text-fill-color" => {
                if let Some(color) = parse_color(value) {
                    style.webkit_text_fill_color = Some(color);
                } else if value.trim() == "transparent" {
                    style.webkit_text_fill_color = Some(rustkit_css::Color::TRANSPARENT);
                }
            }
            _ => {
                // Unknown property, ignore
            }
        }
    }

    /// Apply the initial (default) value for a CSS property.
    pub(crate) fn apply_initial_value(&self, style: &mut ComputedStyle, property: &str) {
        match property {
            "color" => style.color = rustkit_css::Color::BLACK,
            "background-color" => style.background_color = rustkit_css::Color::TRANSPARENT,
            "transform" => style.transform = rustkit_css::TransformList::none(),
            // `initial` / `unset`: no shadow (an earlier declaration's list
            // stayed until R1 on #1290).
            "box-shadow" => style.box_shadows.clear(),
            "transition" | "transition-property" => {
                style.transitions.clear();
                animations::sync_transition_scalars(style, false);
            }
            "animation" | "animation-name" => {
                style.animations.clear();
                animations::sync_animation_scalars(style);
            }
            "outline" => {
                style.outline = rustkit_css::Outline { offset: style.outline.offset.clone(), ..Default::default() };
            }
            "outline-style" => style.outline.style = rustkit_css::OutlineStyle::None,
            "outline-width" => style.outline.width = None,
            "outline-color" => style.outline.color = None,
            "outline-offset" => style.outline.offset = rustkit_css::Length::Zero,
            // `background: initial` / `unset`: no colour, no image.
            "background" => {
                style.background_color = rustkit_css::Color::TRANSPARENT;
                style.background_layers.clear();
                style.background_gradient = None;
                style.background_longhands.clear();
            }
            _ if rustkit_css::mask::canonical_mask_property(property).is_some() => {
                style.mask.reset(property)
            }
            // `flex: initial` / `unset`: 0 1 auto.
            "flex" => {
                style.flex_grow = 0.0;
                style.flex_shrink = 1.0;
                style.flex_basis = rustkit_css::FlexBasis::Auto;
            }
            // Not inherited, so `unset` lands here too: the initial value is
            // `auto`, no ratio.
            "aspect-ratio" => {
                style.aspect_ratio = None;
                style.aspect_ratio_auto = false;
            }
            // Not inherited either: `initial` and `unset` undo a reset's
            // `* { box-sizing: inherit }`.
            "box-sizing" => style.box_sizing = rustkit_css::BoxSizing::ContentBox,
            "-webkit-font-smoothing" | "font-smooth" => {
                style.font_smoothing = rustkit_css::FontSmoothing::Auto
            }
            "text-rendering" => style.text_rendering_geometric_precision = false,
            "appearance" | "-webkit-appearance" => {
                style.appearance = rustkit_css::Appearance::Auto
            }
            "font-size" => style.set_font_size_keyword(4),
            "font-weight" => style.font_weight = rustkit_css::FontWeight::NORMAL,
            "font-style" => style.font_style = rustkit_css::FontStyle::Normal,
            "font-family" => style.font_family = rustkit_css::INITIAL_FONT_FAMILY.to_string(),
            "line-height" => style.line_height = rustkit_css::LineHeight::Normal,
            // A shorthand resets all four sides (it reset only the top, so
            // `padding: 5px; padding: var(--missing)` kept 5px on three).
            "margin" | "padding" | "border-width" => {
                for side in ["top", "right", "bottom", "left"] {
                    let (prefix, suffix) = match property.split_once('-') {
                        Some((p, s)) => (p, format!("-{s}")),
                        None => (property, String::new()),
                    };
                    self.apply_initial_value(style, &format!("{prefix}-{side}{suffix}"));
                }
            }
            "margin-top" => style.margin_top = rustkit_css::Length::Zero,
            "margin-right" => style.margin_right = rustkit_css::Length::Zero,
            "margin-bottom" => style.margin_bottom = rustkit_css::Length::Zero,
            "margin-left" => style.margin_left = rustkit_css::Length::Zero,
            "padding-top" => style.padding_top = rustkit_css::Length::Zero,
            "padding-right" => style.padding_right = rustkit_css::Length::Zero,
            "padding-bottom" => style.padding_bottom = rustkit_css::Length::Zero,
            "padding-left" => style.padding_left = rustkit_css::Length::Zero,
            // The initial width is `medium` on every side (the `border-width`
            // shorthand reaches these through the four-side loop above); a side
            // with no style is zeroed after the cascade (zero_width_of_styleless_sides).
            "border-top-width" => style.border_top_width = rustkit_css::Length::Px(3.0),
            "border-right-width" => style.border_right_width = rustkit_css::Length::Px(3.0),
            "border-bottom-width" => style.border_bottom_width = rustkit_css::Length::Px(3.0),
            "border-left-width" => style.border_left_width = rustkit_css::Length::Px(3.0),
            // The initial style is `none`: a zero used width.
            "border-style" => {
                style.border_top_style = rustkit_css::BorderStyle::None;
                style.border_right_style = rustkit_css::BorderStyle::None;
                style.border_bottom_style = rustkit_css::BorderStyle::None;
                style.border_left_style = rustkit_css::BorderStyle::None;
            }
            "border-top-style" => style.border_top_style = rustkit_css::BorderStyle::None,
            "border-right-style" => style.border_right_style = rustkit_css::BorderStyle::None,
            "border-bottom-style" => style.border_bottom_style = rustkit_css::BorderStyle::None,
            "border-left-style" => style.border_left_style = rustkit_css::BorderStyle::None,
            "width" => {
                style.width = rustkit_css::Length::Auto;
                style.size_declared[0] = true;
            }
            "visibility" => style.visibility = rustkit_css::Visibility::Visible,
            "pointer-events" => style.pointer_events = rustkit_css::PointerEvents::Auto,
            "cursor" => style.cursor = rustkit_css::Cursor::Auto,
            "height" => {
                style.height = rustkit_css::Length::Auto;
                style.size_declared[1] = true;
            }
            // The initial `display` is `inline` (CSS Display 3 §2); it read
            // `block`, so `div { display: unset }` stayed a block.
            "display" => {
                style.display = rustkit_css::Display::Inline;
                style.display_modifier = rustkit_css::DisplayModifier::None;
                style.webkit_box = None;
                style.display_contents_declared = false;
            }
            "opacity" => style.opacity = 1.0,
            "clip-path" | "-webkit-clip-path" => style.clip_path.clear(),
            "clip" => style.clip = None,
            "filter" | "-webkit-filter" => style.filter.clear(),
            "will-change" => {
                style.will_change_holds_fixed = false;
                style.stacks &= !rustkit_css::STACKS_WILL_CHANGE;
            }
            "isolation" => style.stacks &= !rustkit_css::STACKS_ISOLATION,
            "mix-blend-mode" => style.stacks &= !rustkit_css::STACKS_BLEND,
            "perspective" => style.stacks &= !rustkit_css::STACKS_PERSPECTIVE,
            "transform-style" => style.stacks &= !rustkit_css::STACKS_PRESERVE_3D,
            "backdrop-filter" => {
                style.backdrop_filter.clear();
                style.stacks &= !rustkit_css::STACKS_BACKDROP;
            }
            "content-visibility" => style.stacks &= !rustkit_css::STACKS_CONTENT_VISIBILITY,
            "view-transition-name" => style.stacks &= !rustkit_css::STACKS_VIEW_TRANSITION,
            "contain" => style.contain_holds_fixed = false,
            "object-fit" => style.object_fit = "fill".to_string(),
            "object-position" => {
                style.object_position = (0.5, 0.5);
                style.object_position_offset = (0.0, 0.0);
            }
            "float" => style.float = rustkit_css::Float::None,
            "clear" => style.clear = rustkit_css::Clear::None,
            _ => {
                // Unknown property, do nothing
            }
        }
    }
}
