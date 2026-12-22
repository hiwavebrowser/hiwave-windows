use crate::*;

/// Parse a length value from CSS.
///
/// Delegates to rustkit-css: single source of truth for length parsing
/// (units, calc/min/max/clamp, unitless zero). This engine kept a full
/// parallel implementation for months — the exact one-copy-fixed,
/// other-copy-drifts factory Prometheus's duplication audit flagged as P0.
/// The css version is a superset; the local copy and its private
/// calc/min/max/clamp helpers are deleted.
pub(crate) fn parse_length(value: &str) -> Option<rustkit_css::Length> {
    rustkit_css::parse_length(value)
}

/// A `row-gap` / `column-gap` length. `normal` is the initial
/// `Length::Zero` and an explicit `0` is `Px(0.0)`, so layout can tell them
/// apart: a subgrid's `normal` gap is its parent's (CSS Grid 2 §9.5), and
/// its `0` is 0.
pub(crate) fn parse_gap_length(value: &str) -> Option<rustkit_css::Length> {
    if value.trim().eq_ignore_ascii_case("normal") {
        return Some(rustkit_css::Length::Zero);
    }
    match parse_length(value)? {
        rustkit_css::Length::Zero => Some(rustkit_css::Length::Px(0.0)),
        other => Some(other),
    }
}

/// A width keyword that is not a `Length` but one the `width` arm records on its own
/// (`container_query::note_width_value`, layout's `width_max_content`). The computed-value-time gate in
/// `resolve_declaration` lets these through for `width` and `inline-size` only: Chrome substitutes `var()`
/// before it parses, so `--w: max-content; width: var(--w)` is `width: max-content` (#1929 R1). The `height`
/// arm records nothing, and `fit-content()`, `calc-size()`, `anchor-size()` and `stretch` are not sized yet,
/// so those stay invalid at computed-value time (R2).
pub(crate) fn is_width_keyword(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "auto" | "min-content" | "max-content" | "fit-content" | "-webkit-min-content" | "-webkit-max-content"
            | "-webkit-fit-content" | "-webkit-fill-available"
    )
}

/// A length for `width`/`height` and their `min-`/`max-` forms.
///
/// A unitless `0` parses to `Length::Zero`, the enum's default, and layout's
/// sizing code reads only `Px` as a specified size: `height: 0` was laid out
/// as `auto` and `max-height: 0` / `max-width: 0` as `none`, while `0px` was
/// right (CH2.B7: a `height:0` column flex 84px tall, Chromium 0). Stored as
/// `Px(0.0)`, the same as `font-size: 0`.
pub(crate) fn parse_size_length(value: &str) -> Option<rustkit_css::Length> {
    match parse_length(value)? {
        rustkit_css::Length::Zero => Some(rustkit_css::Length::Px(0.0)),
        other => Some(other),
    }
}

/// The same normal and important rule order as the primary cascade. Only
/// the first resolved value containing `ch` needs to visit these again.
#[derive(Default)]
pub(crate) struct ChMetrics<'a> {
    pub(crate) rules: [&'a [(&'a Rule, (usize, usize, usize), usize)]; 2],
    pub(crate) inline: &'a [String],
    pub(crate) advance: Option<f32>,
}

/// Font-relative units in `font-size` use inherited font metrics. The
/// optional line-height after the slash still uses the element's own font.
pub(crate) fn resolve_font_size_ch(property: &str, value: &str, parent: Option<&ComputedStyle>) -> String {
    let (size, rest) = if property == "font" {
        value.split_at(value.find('/').unwrap_or(value.len()))
    } else {
        (value, "")
    };
    if !has_ch_unit(size) {
        return value.to_string();
    }
    let advance = match parent {
        Some(style) => ch_advance_px(style),
        None => ch_advance_px(&ComputedStyle::new()),
    };
    let mut resolved = substitute_ch_units(size, advance);
    resolved.push_str(rest);
    resolved
}

/// Does this value contain a `<number>ch` token?
///
/// Deliberately narrow: only a `ch` immediately after a digit-ish run and not
/// glued to more letters, so identifiers and functions that merely contain the
/// letters (`inch`, `search`, a font named "Chalkboard") never trip it.
pub(crate) fn has_ch_unit(value: &str) -> bool {
    ch_unit_spans(value).next().is_some()
}

/// Byte spans of `<number>ch` tokens, as (start, end, numeric value).
pub(crate) fn ch_unit_spans(value: &str) -> impl Iterator<Item = (usize, usize, f32)> + '_ {
    let bytes = value.as_bytes();
    let mut i = 0usize;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            let start = i;
            // A number: optional sign, digits with at most one dot.
            let mut j = i;
            if bytes[j] == b'-' || bytes[j] == b'+' {
                j += 1;
            }
            let digits_start = j;
            let mut saw_dot = false;
            while j < bytes.len()
                && (bytes[j].is_ascii_digit() || (bytes[j] == b'.' && !saw_dot))
            {
                saw_dot |= bytes[j] == b'.';
                j += 1;
            }
            if j == digits_start {
                i += 1;
                continue;
            }
            // Preceded by an identifier character? Then this is not a length.
            if start > 0 {
                let prev = bytes[start - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
                    i = j.max(start + 1);
                    continue;
                }
            }
            let unit_start = j;
            if bytes[j..].starts_with(b"ch") || bytes[j..].starts_with(b"CH") {
                let after = unit_start + 2;
                let glued = after < bytes.len()
                    && (bytes[after].is_ascii_alphanumeric()
                        || bytes[after] == b'_'
                        || bytes[after] == b'-'
                        || bytes[after] == b'%');
                if !glued {
                    if let Ok(num) = value[start..unit_start].parse::<f32>() {
                        i = after;
                        return Some((start, after, num));
                    }
                }
            }
            i = j.max(start + 1);
        }
        None
    })
}

/// Rewrite every `<n>ch` token in `value` as the equivalent px length.
pub(crate) fn substitute_ch_units(value: &str, advance: f32) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last = 0usize;
    for (start, end, num) in ch_unit_spans(value) {
        out.push_str(&value[last..start]);
        out.push_str(&format!("{}px", num * advance));
        last = end;
    }
    out.push_str(&value[last..]);
    out
}

/// The advance width of "0" in this style's font (CSS Values 3 §5.1.1).
///
/// The spec's fallback when the font has no "0" glyph is 0.5em; we use the
/// same fallback if measurement returns nothing, so a missing font degrades
/// to a defined value instead of collapsing the length to zero.
pub(crate) fn ch_advance_px(style: &ComputedStyle) -> f32 {
    // The caller has run resolve_computed_values on the measurement style.
    let font_size = match style.font_size {
        rustkit_css::Length::Px(px) => px,
        _ => 16.0,
    };
    let measured = rustkit_layout::measure_text_advanced(
        "0",
        &style.font_family,
        font_size,
        style.font_weight,
        style.font_style,
    )
    .width;
    if measured > 0.0 {
        measured
    } else {
        font_size * 0.5
    }
}

/// Parse a shorthand value with 1-4 parts (like margin, padding).
/// Returns (top, right, bottom, left).
/// Zero the width of every `none`/`hidden` border side. Runs after the whole
/// cascade so declaration order between width and style cannot matter.
pub(crate) fn zero_width_of_borderless_sides(style: &mut ComputedStyle) {
    use rustkit_css::{BorderStyle, Length};
    for (side_style, width) in [
        (style.border_top_style, &mut style.border_top_width),
        (style.border_right_style, &mut style.border_right_width),
        (style.border_bottom_style, &mut style.border_bottom_width),
        (style.border_left_style, &mut style.border_left_width),
    ] {
        if side_style == BorderStyle::None {
            *width = Length::Zero;
        }
    }
}

/// The style a `border` / `border-<side>` shorthand sets. One with no style
/// keyword sets the initial value, `none` (CSS Backgrounds 3 §3.6: a
/// shorthand resets what it leaves out), so `border: 5px` paints nothing,
/// as in Chromium 143 (CH2.B18b). It used to keep RustKit's default `Solid`.
pub(crate) fn border_style_keyword(value: &str) -> rustkit_css::BorderStyle {
    value
        .split_whitespace()
        .find_map(|token| rustkit_css::BorderStyle::from_keyword(&token.to_ascii_lowercase()))
        .unwrap_or(rustkit_css::BorderStyle::None)
}

/// An `outline-color` value, lowercase: `Some(None)` for `currentcolor`.
pub(crate) fn parse_outline_color(value: &str) -> Option<Option<rustkit_css::Color>> {
    if value == "currentcolor" {
        return Some(None);
    }
    parse_color(value).map(Some)
}

/// `outline: <color> || <style> || <width>`. A part it does not know, or a
/// part given twice, refuses the whole declaration. What it leaves out goes
/// back to its initial value; `outline-offset` is not part of the shorthand.
pub(crate) fn parse_outline_shorthand(value: &str) -> Option<rustkit_css::Outline> {
    let value = value.to_ascii_lowercase();
    let mut parsed = rustkit_css::Outline::default();
    let (mut style, mut width, mut color) = (false, false, false);
    for part in split_top_level_whitespace(&value) {
        if let Some(s) = rustkit_css::OutlineStyle::from_keyword(part).filter(|_| !style) {
            parsed.style = s;
            style = true;
        } else if let Some(w) = rustkit_css::Outline::parse_width(part).filter(|_| !width) {
            parsed.width = Some(w);
            width = true;
        } else if let Some(c) = parse_outline_color(part).filter(|_| !color) {
            parsed.color = c;
            color = true;
        } else {
            return None;
        }
    }
    (style || width || color).then_some(parsed)
}

/// A `border-*-width` value: a length or `thin`/`medium`/`thick`
/// (1/3/5 px, as Chromium).
pub(crate) fn parse_border_width(value: &str) -> Option<rustkit_css::Length> {
    match value.trim().to_ascii_lowercase().as_str() {
        "thin" => Some(rustkit_css::Length::Px(1.0)),
        "medium" => Some(rustkit_css::Length::Px(3.0)),
        "thick" => Some(rustkit_css::Length::Px(5.0)),
        other => parse_length(other),
    }
}

/// `border-width`: 1–4 [`parse_border_width`] values, sides expanded.
pub(crate) fn parse_border_widths(
    value: &str,
) -> Option<(rustkit_css::Length, rustkit_css::Length, rustkit_css::Length, rustkit_css::Length)> {
    let parts = value
        .split_whitespace()
        .map(parse_border_width)
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [a] => Some((a.clone(), a.clone(), a.clone(), a.clone())),
        [a, b] => Some((a.clone(), b.clone(), a.clone(), b.clone())),
        [a, b, c] => Some((a.clone(), b.clone(), c.clone(), b.clone())),
        [a, b, c, d] => Some((a.clone(), b.clone(), c.clone(), d.clone())),
        _ => None,
    }
}

thread_local! {
    /// Set while the element being cascaded is a form control whose UA
    /// border lives in layout, not in its style (`medium_if_unset`).
    pub(crate) static UA_CONTROL_BORDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Holds `UA_CONTROL_BORDER` for one element's cascade and restores the
/// previous value on drop (every return path, and a nested cascade).
pub(crate) struct UaControlBorderScope(#[allow(dead_code)] TlsCellGuard<bool>);

impl UaControlBorderScope {
    pub(crate) fn enter(tag_name: &str) -> Self {
        let control = matches!(&*lower_tag(tag_name), "input" | "textarea" | "button" | "select");
        Self(TlsCellGuard::replace(&UA_CONTROL_BORDER, control))
    }
}

pub(crate) const BORDER_SIDE_TOP: u8 = 1;
pub(crate) const BORDER_SIDE_RIGHT: u8 = 2;
pub(crate) const BORDER_SIDE_BOTTOM: u8 = 4;
pub(crate) const BORDER_SIDE_LEFT: u8 = 8;
pub(crate) const BORDER_SIDES_ALL: u8 = 15;

thread_local! {
    /// The sides (`BORDER_SIDE_*`) of the element being cascaded that some
    /// origin gave a `border-style` (`zero_width_of_styleless_sides`).
    pub(crate) static BORDER_STYLE_DECLARED: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    /// The element's border longhands as the UA sheet left them, taken by
    /// `note_ua_border_sides` before any author rule: what `revert` (and
    /// `revert-layer` in a stylesheet rule) rolls a border property back
    /// to (CH2.B18b).
    pub(crate) static UA_BORDER: std::cell::RefCell<Option<BorderSnapshot>> = const { std::cell::RefCell::new(None) };
    /// The border longhands as the author's stylesheet rules left them,
    /// taken before the element's `style` attribute applies: what
    /// `revert-layer` in that attribute rolls back to (CSS Cascade 5 §7.3:
    /// the style attribute is a layer above every author layer, so
    /// `border: revert-layer` there keeps a stylesheet's `border: 40px`,
    /// as Chromium 148 does).
    pub(crate) static AUTHOR_BORDER: std::cell::RefCell<Option<BorderSnapshot>> = const { std::cell::RefCell::new(None) };
    /// Whether the declarations being applied are the `style` attribute's.
    pub(crate) static INLINE_STYLE_PASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether they are its `!important` ones (the second inline pass).
    pub(crate) static INLINE_IMPORTANT_PASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The border longhands as the author stylesheets' `!important` rules
    /// left them, taken before the attribute's `!important` pass, and the
    /// longhands those rules wrote (`border_longhand_mask`). A `border:
    /// revert-layer !important` in the attribute rolls each longhand back
    /// to this where an important rule set it, else to `AUTHOR_BORDER`:
    /// the attribute's normal declarations are the same layer and go
    /// too (CSS Cascade 5 §7.3; #987 second HOLD: the normal pass's
    /// snapshot was reused and an important stylesheet border was lost).
    pub(crate) static AUTHOR_IMPORTANT_BORDER: std::cell::RefCell<Option<BorderSnapshot>> = const { std::cell::RefCell::new(None) };
    pub(crate) static AUTHOR_IMPORTANT_BORDER_MASK: std::cell::Cell<u16> = const { std::cell::Cell::new(0) };
}

/// The bits of a longhand mask (`AUTHOR_IMPORTANT_BORDER_MASK`) for the
/// `BORDER_SIDE_*` sides and `BORDER_PART_*` parts a property covers: side
/// bits in the low nibble for widths, the next for styles, the next for
/// colours.
pub(crate) fn border_longhand_mask(sides: u8, parts: u8) -> u16 {
    let mut mask = 0u16;
    for (part, shift) in [(BORDER_PART_WIDTH, 0), (BORDER_PART_STYLE, 4), (BORDER_PART_COLOR, 8)] {
        if parts & part != 0 {
            mask |= (sides as u16) << shift;
        }
    }
    mask
}

/// One element's border longhands (top, right, bottom, left) and which
/// sides had a declared style at that point, as `revert` restores them.
#[derive(Clone)]
pub(crate) struct BorderSnapshot {
    widths: [rustkit_css::Length; 4],
    styles: [rustkit_css::BorderStyle; 4],
    colors: [rustkit_css::Color; 4],
    declared: u8,
}

impl BorderSnapshot {
    pub(crate) fn take(style: &ComputedStyle) -> Self {
        Self {
            widths: [
                style.border_top_width.clone(),
                style.border_right_width.clone(),
                style.border_bottom_width.clone(),
                style.border_left_width.clone(),
            ],
            styles: [
                style.border_top_style,
                style.border_right_style,
                style.border_bottom_style,
                style.border_left_style,
            ],
            colors: [
                style.border_top_color,
                style.border_right_color,
                style.border_bottom_color,
                style.border_left_color,
            ],
            declared: BORDER_STYLE_DECLARED.with(std::cell::Cell::get),
        }
    }
}

/// The parts of a border side a property covers (`border_property_parts`).
pub(crate) const BORDER_PART_WIDTH: u8 = 1;
pub(crate) const BORDER_PART_STYLE: u8 = 2;
pub(crate) const BORDER_PART_COLOR: u8 = 4;
pub(crate) const BORDER_PARTS_ALL: u8 = 7;

/// Holds `BORDER_STYLE_DECLARED`, the border snapshots and the inline flag for one
/// element's (or pseudo-element's) cascade and restores the previous values
/// on drop. A form control starts with every side declared: Chromium's UA
/// sheet gives input, textarea, button and select a border style, so
/// `border-width` alone applies there.
pub(crate) struct BorderStyleDeclaredScope {
    declared: u8,
    ua: Option<BorderSnapshot>,
    author: Option<BorderSnapshot>,
    author_important: Option<BorderSnapshot>,
    author_important_mask: u16,
    inline: bool,
    inline_important: bool,
}

impl BorderStyleDeclaredScope {
    pub(crate) fn enter(tag_name: &str) -> Self {
        let control = matches!(&*lower_tag(tag_name), "input" | "textarea" | "button" | "select");
        let start = if control { BORDER_SIDES_ALL } else { 0 };
        Self {
            declared: BORDER_STYLE_DECLARED.with(|c| c.replace(start)),
            ua: UA_BORDER.with(|c| c.replace(None)),
            author: AUTHOR_BORDER.with(|c| c.replace(None)),
            author_important: AUTHOR_IMPORTANT_BORDER.with(|c| c.replace(None)),
            author_important_mask: AUTHOR_IMPORTANT_BORDER_MASK.with(|c| c.replace(0)),
            inline: INLINE_STYLE_PASS.with(|c| c.replace(false)),
            inline_important: INLINE_IMPORTANT_PASS.with(|c| c.replace(false)),
        }
    }
}

impl Drop for BorderStyleDeclaredScope {
    fn drop(&mut self) {
        BORDER_STYLE_DECLARED.with(|c| c.set(self.declared));
        UA_BORDER.with(|c| *c.borrow_mut() = self.ua.take());
        AUTHOR_BORDER.with(|c| *c.borrow_mut() = self.author.take());
        AUTHOR_IMPORTANT_BORDER.with(|c| *c.borrow_mut() = self.author_important.take());
        AUTHOR_IMPORTANT_BORDER_MASK.with(|c| c.set(self.author_important_mask));
        INLINE_STYLE_PASS.with(|c| c.set(self.inline));
        INLINE_IMPORTANT_PASS.with(|c| c.set(self.inline_important));
    }
}

/// The `BORDER_SIDE_*` bits and `BORDER_PART_*` bits a border property
/// covers, or `None` for any other property: the `border` shorthand is
/// every side and part, `border-top` one side's three parts, `border-width`
/// every side's width, `border-top-width` one side's width.
pub(crate) fn border_property_parts(property: &str) -> Option<(u8, u8)> {
    let rest = property.strip_prefix("border")?;
    if rest.is_empty() {
        return Some((BORDER_SIDES_ALL, BORDER_PARTS_ALL));
    }
    let rest = rest.strip_prefix('-')?;
    let (sides, part) = match rest.split_once('-') {
        Some((side @ ("top" | "right" | "bottom" | "left"), part)) => (border_side_bit(side_property(side)), part),
        None if matches!(rest, "top" | "right" | "bottom" | "left") => {
            return Some((border_side_bit(side_property(rest)), BORDER_PARTS_ALL));
        }
        _ => (BORDER_SIDES_ALL, rest),
    };
    let parts = match part {
        "width" => BORDER_PART_WIDTH,
        "style" => BORDER_PART_STYLE,
        "color" => BORDER_PART_COLOR,
        _ => return None,
    };
    Some((sides, parts))
}

/// `border-<side>`, for `border_side_bit`.
pub(crate) fn side_property(side: &str) -> &'static str {
    match side {
        "top" => "border-top",
        "right" => "border-right",
        "bottom" => "border-bottom",
        _ => "border-left",
    }
}

/// CH2.B18b: `revert` / `revert-layer` on a border property rolls every
/// longhand it covers back to an earlier cascade state (CSS Cascade 5
/// §7.3): `revert` to the UA sheet's (`UA_BORDER`, taken before any
/// author rule), `revert-layer` in the `style` attribute to the author
/// stylesheets' (`AUTHOR_BORDER`, taken before the attribute applies), and
/// `revert-layer` in a stylesheet rule to the UA sheet's too, which is
/// right for an unlayered rule and an approximation inside `@layer`
/// (there is no per-layer snapshot). Widths and colours come back with the
/// style: an `<input>` given `border: 40px solid red` by a rule and
/// `border: revert` inline is back to its UA frame, 58×16 in Chromium 148
/// (#987 R1 HOLD: only the style came back and the 40px red frame stayed).
/// A side whose snapshot had no declared style loses its declared bit, so
/// `zero_width_of_styleless_sides` makes it `none` with a 0 width, as the
/// UA leaves a div. The declaration was dropped before this row, so an
/// author's frame stayed.
pub(crate) fn revert_border(style: &mut ComputedStyle, sides: u8, parts: u8, layer: bool) {
    let from = if layer && INLINE_STYLE_PASS.with(std::cell::Cell::get) {
        let author = AUTHOR_BORDER.with(|c| c.borrow().clone());
        if INLINE_IMPORTANT_PASS.with(std::cell::Cell::get) {
            // The attribute's `!important` pass: the author stylesheets'
            // important rules are the layers below; where they set a
            // longhand, their value, else the normal rules' (the
            // attribute's own normal declarations are the same layer and
            // roll back with it).
            let important = AUTHOR_IMPORTANT_BORDER.with(|c| c.borrow().clone());
            let mask = AUTHOR_IMPORTANT_BORDER_MASK.with(std::cell::Cell::get);
            match (author, important) {
                (Some(mut merged), Some(important)) => {
                    for i in 0..4 {
                        let bit = 1u8 << i;
                        if mask & border_longhand_mask(bit, BORDER_PART_WIDTH) != 0 {
                            merged.widths[i] = important.widths[i].clone();
                        }
                        if mask & border_longhand_mask(bit, BORDER_PART_STYLE) != 0 {
                            merged.styles[i] = important.styles[i];
                            merged.declared = (merged.declared & !bit) | (important.declared & bit);
                        }
                        if mask & border_longhand_mask(bit, BORDER_PART_COLOR) != 0 {
                            merged.colors[i] = important.colors[i];
                        }
                    }
                    Some(merged)
                }
                (author, important) => important.or(author),
            }
        } else {
            author
        }
    } else {
        UA_BORDER.with(|c| c.borrow().clone())
    };
    let Some(from) = from else {
        return;
    };
    let widths = [
        &mut style.border_top_width,
        &mut style.border_right_width,
        &mut style.border_bottom_width,
        &mut style.border_left_width,
    ];
    let styles = [
        &mut style.border_top_style,
        &mut style.border_right_style,
        &mut style.border_bottom_style,
        &mut style.border_left_style,
    ];
    let colors = [
        &mut style.border_top_color,
        &mut style.border_right_color,
        &mut style.border_bottom_color,
        &mut style.border_left_color,
    ];
    for (i, (width, (side_style, color))) in widths.into_iter().zip(styles.into_iter().zip(colors)).enumerate() {
        let bit = 1u8 << i;
        if sides & bit == 0 {
            continue;
        }
        if parts & BORDER_PART_WIDTH != 0 {
            *width = from.widths[i].clone();
        }
        if parts & BORDER_PART_COLOR != 0 {
            *color = from.colors[i];
        }
        if parts & BORDER_PART_STYLE != 0 {
            *side_style = from.styles[i];
            BORDER_STYLE_DECLARED.with(|c| {
                let declared = c.get() & !bit;
                c.set(declared | (from.declared & bit));
            });
        }
        // A UA width of `Zero` is "unset" on an element the UA gave no
        // style (a div): with a declared style the side is `medium`, as
        // `border-style` alone makes it (`div { border: 5px solid }` then
        // `border-width: revert` is 3px in Chromium). On a control the UA
        // declared the style and `Zero` is its own frame: left alone.
        if parts & BORDER_PART_WIDTH != 0
            && from.declared & bit == 0
            && BORDER_STYLE_DECLARED.with(|c| c.get() & bit != 0)
        {
            medium_if_unset(width, *side_style);
        }
    }
}

/// Record that `sides` were given a border style in this cascade.
pub(crate) fn note_border_style(sides: u8) {
    BORDER_STYLE_DECLARED.with(|c| c.set(c.get() | sides));
}

/// The `BORDER_SIDE_*` bit of a `border-<side>[-style]` property name.
pub(crate) fn border_side_bit(property: &str) -> u8 {
    match property.strip_prefix("border-").and_then(|p| p.split('-').next()) {
        Some("top") => BORDER_SIDE_TOP,
        Some("right") => BORDER_SIDE_RIGHT,
        Some("bottom") => BORDER_SIDE_BOTTOM,
        _ => BORDER_SIDE_LEFT,
    }
}

/// The UA arms of `compute_style_for_element` set border widths without a
/// style field; each of those sides has a UA style in Chromium.
pub(crate) fn note_ua_border_sides(style: &ComputedStyle) {
    let zero = rustkit_css::Length::Zero;
    for (bit, width) in [
        (BORDER_SIDE_TOP, &style.border_top_width),
        (BORDER_SIDE_RIGHT, &style.border_right_width),
        (BORDER_SIDE_BOTTOM, &style.border_bottom_width),
        (BORDER_SIDE_LEFT, &style.border_left_width),
    ] {
        if *width != zero {
            note_border_style(bit);
        }
    }
    // Author rules come after this point: what the border is now is the
    // UA's, which `revert` restores.
    UA_BORDER.with(|c| *c.borrow_mut() = Some(BorderSnapshot::take(style)));
}

/// CH2.B18 R1 hold 2: a side no origin gave a `border-style` is `none`
/// (the initial value), so its used width is 0 whatever `border-width`
/// said, a keyword or a length (CSS Backgrounds 3 §3.3; Chromium 143:
/// `div { border-width: thick }` is 0px). RustKit's initial `BorderStyle`
/// is `Solid`, so the cascade tracks which sides were declared instead.
/// The `border` shorthands count as declaring a style; one without a style
/// keyword declares `none` (`border_style_keyword`).
pub(crate) fn zero_width_of_styleless_sides(style: &mut ComputedStyle) {
    let declared = BORDER_STYLE_DECLARED.with(std::cell::Cell::get);
    for (bit, side_style, width) in [
        (BORDER_SIDE_TOP, &mut style.border_top_style, &mut style.border_top_width),
        (BORDER_SIDE_RIGHT, &mut style.border_right_style, &mut style.border_right_width),
        (BORDER_SIDE_BOTTOM, &mut style.border_bottom_style, &mut style.border_bottom_width),
        (BORDER_SIDE_LEFT, &mut style.border_left_style, &mut style.border_left_width),
    ] {
        if declared & bit == 0 {
            // CH2.B18b: the style too, so a width written after the
            // cascade (an animation or transition, `on_style`) is zeroed
            // again by `zero_width_of_borderless_sides`.
            *side_style = rustkit_css::BorderStyle::None;
            *width = rustkit_css::Length::Zero;
        }
    }
}

/// CH2.B18 (1): a side given a style keeps its width, or takes `medium`
/// (3px, the initial `border-width`) when no width was declared. The
/// initial `BorderStyle` is `Solid`, so the unset width (`Length::Zero`;
/// an authored `0` is `Px(0.0)`) can't start at 3px itself. `none` sides
/// are zeroed after the cascade (`zero_width_of_borderless_sides`).
///
/// Not on `input`, `textarea`, `button` or `select` (R1 hold on #950): their
/// UA border (2/1/2/1 px in Chromium 143) is not in the style. Layout reads
/// an unset width on a control as "the UA border"
/// (`form_control_intrinsic_size`'s calibrated blobs,
/// `content_box_control_extra`), so `border-style: solid` keeps it, as in
/// Chromium, instead of adding 3px on top.
pub(crate) fn medium_if_unset(width: &mut rustkit_css::Length, side_style: rustkit_css::BorderStyle) {
    if UA_CONTROL_BORDER.with(std::cell::Cell::get) {
        return;
    }
    if side_style != rustkit_css::BorderStyle::None && *width == rustkit_css::Length::Zero {
        *width = rustkit_css::Length::Px(3.0);
    }
}

/// Parse a `border` / `border-<side>` shorthand: `<width> || <style> || <color>`.
/// ComputedStyle has no border-style field, so the style keyword only matters
/// for `none`/`hidden` (which force a zero width, matching how the box would
/// paint). Color tokens may contain spaces (`rgb(1, 2, 3)`), so everything
/// that isn't a width or style keyword is re-joined and handed to parse_color.
pub(crate) fn parse_border_shorthand(
    value: &str,
) -> Option<(rustkit_css::Length, Option<rustkit_css::Color>)> {
    const STYLE_KEYWORDS: [&str; 10] = [
        "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset", "none",
        "hidden",
    ];

    let mut width: Option<rustkit_css::Length> = None;
    let mut style_none = false;
    let mut saw_style = false;
    let mut color_parts: Vec<&str> = Vec::new();

    // Split outside parentheses: `rgb(0 0 0 / 10%)` is one colour token,
    // and its `0`s must not be read as a width.
    for token in split_top_level_whitespace(value) {
        let lower = token.to_ascii_lowercase();
        if STYLE_KEYWORDS.contains(&lower.as_str()) {
            saw_style = true;
            style_none = matches!(lower.as_str(), "none" | "hidden");
        } else if width.is_none() && (lower == "thin" || lower == "medium" || lower == "thick") {
            width = Some(rustkit_css::Length::Px(match lower.as_str() {
                "thin" => 1.0,
                "thick" => 5.0,
                _ => 3.0,
            }));
        } else if width.is_none() && parse_length(token).is_some() {
            width = parse_length(token);
        } else {
            color_parts.push(token);
        }
    }

    if width.is_none() && !saw_style && color_parts.is_empty() {
        return None; // Nothing recognizable — drop, don't guess.
    }

    // `border: solid` etc. → medium width per spec.
    let mut resolved_width = width.unwrap_or(rustkit_css::Length::Px(3.0));
    if style_none {
        resolved_width = rustkit_css::Length::Zero;
    }
    // A token that is neither width, style nor colour makes the whole
    // declaration invalid: it is dropped, not applied as `medium none`.
    // A colour RustKit cannot resolve yet (`currentcolor`, `oklch()`) is
    // valid: width and style apply and the colour is left as it was.
    let color = match color_parts.as_slice() {
        [] => None,
        [one] if is_unresolved_color(one) && parse_color(one).is_none() => None,
        _ => Some(parse_color(&color_parts.join(" "))?),
    };
    Some((resolved_width, color))
}

/// `rgb(` / `rgba(` / `hsl(` / `hsla(`, which parse_color reads in full.
pub(crate) fn is_rgb_or_hsl(token: &str) -> bool {
    let lower = token.trim().to_ascii_lowercase();
    ["rgb(", "rgba(", "hsl(", "hsla("]
        .iter()
        .any(|f| lower.starts_with(f))
}

/// A colour CSS accepts that `parse_color` cannot resolve yet: the
/// `currentcolor` keyword, a colour function other than `rgb()`/`hsl()`
/// (`oklch()`, `color()`, `light-dark()`, ...), or an `rgb()`/`hsl()` that
/// is valid but not read yet (relative colour). A shorthand naming one
/// is valid, so it must be kept with the colour left unpainted, not dropped
/// whole as if the token were junk.
pub(crate) fn is_unresolved_color(token: &str) -> bool {
    // `rgb()` / `hsl()` are not here: parse_color reads both syntaxes, so
    // one it refuses is invalid and must drop the declaration, unless it
    // is valid CSS the parser does not read yet (`rgb(from red r g b)`,
    // `mod()` in a channel): is_unreadable_color_function.
    const COLOR_FUNCTIONS: [&str; 9] = [
        "hwb(",
        "lab(",
        "lch(",
        "oklab(",
        "oklch(",
        "color(",
        "color-mix(",
        "light-dark(",
        "contrast-color(",
    ];
    let lower = token.trim().to_ascii_lowercase();
    lower == "currentcolor"
        || (lower.ends_with(')') && COLOR_FUNCTIONS.iter().any(|f| lower.starts_with(f)))
        || rustkit_css::is_unreadable_color_function(&lower)
}

pub(crate) fn parse_shorthand_4(
    value: &str,
) -> Option<(
    rustkit_css::Length,
    rustkit_css::Length,
    rustkit_css::Length,
    rustkit_css::Length,
)> {
    let parts: Vec<&str> = value.split_whitespace().collect();

    match parts.len() {
        1 => {
            let v = parse_length(parts[0])?;
            Some((v.clone(), v.clone(), v.clone(), v))
        }
        2 => {
            let tb = parse_length(parts[0])?;
            let lr = parse_length(parts[1])?;
            Some((tb.clone(), lr.clone(), tb, lr))
        }
        3 => {
            let t = parse_length(parts[0])?;
            let lr = parse_length(parts[1])?;
            let b = parse_length(parts[2])?;
            Some((t, lr.clone(), b, lr))
        }
        4 => {
            let t = parse_length(parts[0])?;
            let r = parse_length(parts[1])?;
            let b = parse_length(parts[2])?;
            let l = parse_length(parts[3])?;
            Some((t, r, b, l))
        }
        _ => None,
    }
}

/// A logical property's physical target(s) in horizontal-tb, ltr.
pub(crate) enum LogicalMapping {
    Side(&'static str),
    /// A two-value shorthand: `(start, end)`.
    Pair(&'static str, &'static str),
    /// A shorthand whose whole value goes to both sides (`border-inline:
    /// 1px solid red`).
    Both(&'static str, &'static str),
}


/// css-logical-1 flow-relative margin / padding / inset / border / size names,
/// mapped for horizontal-tb, ltr: inline-start = left, block-start = top,
/// inline-size = width.
pub(crate) fn logical_to_physical(property: &str) -> Option<LogicalMapping> {
    use LogicalMapping::{Both, Pair, Side};
    Some(match property {
        "border-inline-start" => Side("border-left"),
        "border-inline-end" => Side("border-right"),
        "border-block-start" => Side("border-top"),
        "border-block-end" => Side("border-bottom"),
        "border-inline" => Both("border-left", "border-right"),
        "border-block" => Both("border-top", "border-bottom"),
        "border-inline-start-width" => Side("border-left-width"),
        "border-inline-end-width" => Side("border-right-width"),
        "border-block-start-width" => Side("border-top-width"),
        "border-block-end-width" => Side("border-bottom-width"),
        "border-inline-width" => Pair("border-left-width", "border-right-width"),
        "border-block-width" => Pair("border-top-width", "border-bottom-width"),
        "border-inline-start-style" => Side("border-left-style"),
        "border-inline-end-style" => Side("border-right-style"),
        "border-block-start-style" => Side("border-top-style"),
        "border-block-end-style" => Side("border-bottom-style"),
        "border-inline-style" => Pair("border-left-style", "border-right-style"),
        "border-block-style" => Pair("border-top-style", "border-bottom-style"),
        "border-inline-start-color" => Side("border-left-color"),
        "border-inline-end-color" => Side("border-right-color"),
        "border-block-start-color" => Side("border-top-color"),
        "border-block-end-color" => Side("border-bottom-color"),
        "border-inline-color" => Pair("border-left-color", "border-right-color"),
        "border-block-color" => Pair("border-top-color", "border-bottom-color"),
        "margin-inline-start" => Side("margin-left"),
        "margin-inline-end" => Side("margin-right"),
        "margin-block-start" => Side("margin-top"),
        "margin-block-end" => Side("margin-bottom"),
        "margin-inline" => Pair("margin-left", "margin-right"),
        "margin-block" => Pair("margin-top", "margin-bottom"),
        "padding-inline-start" => Side("padding-left"),
        "padding-inline-end" => Side("padding-right"),
        "padding-block-start" => Side("padding-top"),
        "padding-block-end" => Side("padding-bottom"),
        "padding-inline" => Pair("padding-left", "padding-right"),
        "padding-block" => Pair("padding-top", "padding-bottom"),
        "inset-inline-start" => Side("left"),
        "inset-inline-end" => Side("right"),
        "inset-block-start" => Side("top"),
        "inset-block-end" => Side("bottom"),
        "inset-inline" => Pair("left", "right"),
        "inset-block" => Pair("top", "bottom"),
        // The flow-relative sizes (LOGICAL-SIZE, css-logical-1 §4.1). One property with the
        // physical one for the cascade: mapped at the declaration, the later of the two wins.
        "inline-size" => Side("width"),
        "block-size" => Side("height"),
        "min-inline-size" => Side("min-width"),
        "min-block-size" => Side("min-height"),
        "max-inline-size" => Side("max-width"),
        "max-block-size" => Side("max-height"),
        _ => return None,
    })
}

/// `property`, a physical name from [`logical_to_physical`] (horizontal-tb ltr: `left` is
/// inline-start, `right` inline-end, `top` block-start, `bottom` block-end), with its side
/// moved to where `flow` puts that flow-relative side. Sizes keep their names.
pub(crate) fn flow_side(property: &'static str, flow: rustkit_css::LogicalFlow) -> std::borrow::Cow<'static, str> {
    use rustkit_css::PhysicalSide;
    if flow == rustkit_css::LogicalFlow::default() {
        return std::borrow::Cow::Borrowed(property);
    }
    let [block_start, inline_end, block_end, inline_start] = flow.sides();
    let name = |side: PhysicalSide| match side {
        PhysicalSide::Top => "top",
        PhysicalSide::Right => "right",
        PhysicalSide::Bottom => "bottom",
        PhysicalSide::Left => "left",
    };
    let parts: Vec<&str> = property
        .split('-')
        .map(|part| match part {
            "left" => name(inline_start),
            "right" => name(inline_end),
            "top" => name(block_start),
            "bottom" => name(block_end),
            other => other,
        })
        .collect();
    std::borrow::Cow::Owned(parts.join("-"))
}

/// `direction`, `writing-mode` or `-webkit-writing-mode`: the properties `logical_flow` follows.
pub(crate) fn is_flow_property(property: &str) -> bool {
    matches!(property, "direction" | "writing-mode" | "-webkit-writing-mode")
}

/// One cascaded `direction` / `writing-mode` declaration's part in `style.logical_flow`.
/// `value` is `None` for a `var()` that resolved to nothing, which is `unset`: for these
/// inherited properties `unset`, `inherit` and `revert` take the parent's value (the main
/// pass's `reverted` filter already dropped what a `revert-layer` rolls back).
pub(crate) fn seed_logical_flow(
    style: &mut ComputedStyle,
    parent: rustkit_css::LogicalFlow,
    property: &str,
    value: Option<&str>,
) {
    let from_parent = value.map_or(true, |v| {
        matches!(v.trim().to_ascii_lowercase().as_str(), "inherit" | "unset" | "revert")
    });
    if property == "direction" {
        if from_parent {
            style.logical_flow.direction = parent.direction;
        } else if let Some(direction) = value.and_then(flow_direction) {
            style.logical_flow.direction = direction;
        }
    } else if from_parent {
        style.logical_flow.writing_mode = parent.writing_mode;
    } else if let Some(mode) = value.and_then(flow_writing_mode) {
        style.logical_flow.writing_mode = mode;
    }
}

/// A `writing-mode` value's mode, `None` for a value the cascade leaves as it was.
pub(crate) fn flow_writing_mode(value: &str) -> Option<rustkit_css::WritingMode> {
    use rustkit_css::WritingMode::{HorizontalTb, VerticalLr, VerticalRl};
    Some(match value.trim().to_ascii_lowercase().as_str() {
        "horizontal-tb" | "initial" | "lr" | "lr-tb" | "rl" | "rl-tb" => HorizontalTb,
        "vertical-rl" | "tb-rl" | "tb" | "sideways-rl" => VerticalRl,
        "vertical-lr" => VerticalLr,
        _ => return None,
    })
}

/// A `direction` value (or `dir` attribute), `None` for anything else.
pub(crate) fn flow_direction(value: &str) -> Option<rustkit_css::Direction> {
    match value.trim().to_ascii_lowercase().as_str() {
        "ltr" | "initial" => Some(rustkit_css::Direction::Ltr),
        "rtl" => Some(rustkit_css::Direction::Rtl),
        _ => None,
    }
}

/// Check if a CSS property is inherited by default.
pub(crate) fn is_inherited_property(property: &str) -> bool {
    matches!(
        property,
        "color"
            | "font"
            | "font-family"
            | "font-size"
            | "font-style"
            | "font-weight"
            | "line-height"
            | "text-align"
            | "text-decoration"
            | "text-transform"
            | "letter-spacing"
            | "word-spacing"
            | "white-space"
            | "visibility"
            | "pointer-events"
            | "cursor"
            | "direction"
            | "writing-mode"
    )
}

/// Split a declaration value at top-level whitespace and `/`, keeping
/// anything inside parentheses whole (`calc(1px / 2)` is one token). The
/// slash comes back as its own `"/"` token.
pub(crate) fn split_radius_tokens(value: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (i, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        let boundary = depth == 0 && (ch.is_whitespace() || ch == '/');
        if boundary {
            if let Some(from) = start.take() {
                tokens.push(&value[from..i]);
            }
            if ch == '/' {
                tokens.push(&value[i..i + 1]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(from) = start {
        tokens.push(&value[from..]);
    }
    tokens
}

/// 1–4 radii expanded to `[top-left, top-right, bottom-right, bottom-left]`
/// (CSS Backgrounds 3 §5.1). None for a bad token, no value, or more than
/// four. A negative radius is invalid.
pub(crate) fn expand_radius_values(tokens: &[&str]) -> Option<[rustkit_css::Length; 4]> {
    let v: Vec<rustkit_css::Length> = tokens
        .iter()
        .map(|t| rustkit_css::parse_length(t))
        .collect::<Option<_>>()?;
    if v.iter()
        .any(|l| matches!(l, rustkit_css::Length::Px(px) if *px < 0.0))
    {
        return None;
    }
    Some(match v.as_slice() {
        [a] => [a.clone(), a.clone(), a.clone(), a.clone()],
        [a, b] => [a.clone(), b.clone(), a.clone(), b.clone()],
        [a, b, c] => [a.clone(), b.clone(), c.clone(), b.clone()],
        [a, b, c, d] => [a.clone(), b.clone(), c.clone(), d.clone()],
        _ => return None,
    })
}

/// The `border-radius` shorthand: 1–4 horizontal radii, then optionally `/`
/// and 1–4 vertical radii, as `[top-left, top-right, bottom-right,
/// bottom-left]`. Without a slash each corner's vertical radius is its
/// horizontal one. None for anything it cannot read whole.
pub(crate) fn parse_border_radius_shorthand(value: &str) -> Option<[rustkit_css::CornerRadius; 4]> {
    let tokens = split_radius_tokens(value);
    let mut halves = tokens.split(|t| *t == "/");
    let horizontal = expand_radius_values(halves.next()?)?;
    let vertical = match halves.next() {
        Some(half) => expand_radius_values(half)?,
        None => horizontal.clone(),
    };
    if halves.next().is_some() {
        return None;
    }
    let [h0, h1, h2, h3] = horizontal;
    let [v0, v1, v2, v3] = vertical;
    let corner = |horizontal, vertical| rustkit_css::CornerRadius {
        horizontal,
        vertical,
    };
    Some([
        corner(h0, v0),
        corner(h1, v1),
        corner(h2, v2),
        corner(h3, v3),
    ])
}

/// One corner's longhand (`border-top-left-radius`): one radius for both
/// axes, or a horizontal then a vertical one. There is no slash here.
pub(crate) fn parse_corner_radius(value: &str) -> Option<rustkit_css::CornerRadius> {
    let tokens = split_radius_tokens(value);
    let (horizontal, vertical) = match tokens.as_slice() {
        [both] => (*both, *both),
        [horizontal, vertical] => (*horizontal, *vertical),
        _ => return None,
    };
    let [horizontal, vertical, ..] = expand_radius_values(&[horizontal, vertical])?;
    Some(rustkit_css::CornerRadius {
        horizontal,
        vertical,
    })
}

/// Parse a box-shadow value from CSS.
/// Supports: offset-x offset-y [blur [spread]] color [inset]
pub(crate) fn parse_box_shadow(value: &str) -> Option<rustkit_css::BoxShadow> {
    let value = value.trim();
    if value.is_empty() || value == "none" {
        return None;
    }

    let mut shadow = rustkit_css::BoxShadow::new();

    // Check for "inset" keyword
    let (value, inset) = if value.starts_with("inset") {
        // SAFETY: strip_prefix will succeed because we just checked starts_with("inset")
        (value.strip_prefix("inset").unwrap().trim(), true)
    } else if value.ends_with("inset") {
        // SAFETY: strip_suffix will succeed because we just checked ends_with("inset")
        (value.strip_suffix("inset").unwrap().trim(), true)
    } else {
        (value, false)
    };
    shadow.inset = inset;

    // Split into tokens, being careful about rgba() which contains commas
    let mut parts: Vec<&str> = Vec::new();
    let mut current_start = 0;
    let mut paren_depth = 0;

    for (i, ch) in value.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth -= 1,
            ' ' if paren_depth == 0 => {
                let part = value[current_start..i].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                current_start = i + 1;
            }
            _ => {}
        }
    }
    // Don't forget the last part
    let last_part = value[current_start..].trim();
    if !last_part.is_empty() {
        parts.push(last_part);
    }

    // Parse parts: expect at least 2 lengths + 1 color
    // Format: offset-x offset-y [blur [spread]] color
    let mut lengths: Vec<f32> = Vec::new();
    let mut color_value = None;

    for part in parts {
        // Try as length first
        if let Some(length) = parse_length(part) {
            lengths.push(length.to_px(16.0, rustkit_css::root_font_px(), 0.0));
        } else {
            // Must be a color
            if let Some(c) = parse_color(part) {
                color_value = Some(c);
            } else if is_rgb_or_hsl(part) && !is_unresolved_color(part) {
                // A bad `rgb()` / `hsl()` (`rgb(1, 2 3)`) makes the shadow
                // invalid; Chromium drops it rather than painting a default.
                // One RustKit cannot read yet (`rgb(from red r g b)`) is
                // valid: the shadow stays, in its default colour.
                return None;
            }
        }
    }

    // Assign lengths
    if lengths.len() >= 2 {
        shadow.offset_x = lengths[0];
        shadow.offset_y = lengths[1];
    } else {
        return None; // Need at least offset-x and offset-y
    }

    if lengths.len() >= 3 {
        shadow.blur_radius = lengths[2].max(0.0);
    }

    if lengths.len() >= 4 {
        shadow.spread_radius = lengths[3];
    }

    // Set color
    shadow.color = color_value.unwrap_or(rustkit_css::Color::new(0, 0, 0, 0.5));

    Some(shadow)
}

/// Parse an overflow value.
pub(crate) fn parse_overflow(value: &str) -> rustkit_css::Overflow {
    match value.trim() {
        "visible" => rustkit_css::Overflow::Visible,
        "hidden" => rustkit_css::Overflow::Hidden,
        "scroll" => rustkit_css::Overflow::Scroll,
        "auto" => rustkit_css::Overflow::Auto,
        "clip" => rustkit_css::Overflow::Clip,
        _ => rustkit_css::Overflow::Visible,
    }
}

/// Parse a CSS time value (e.g., "0.3s", "300ms") into seconds.
pub(crate) fn parse_time(value: &str) -> Option<f32> {
    let value = value.trim();
    if value.ends_with("ms") {
        value[..value.len() - 2]
            .parse::<f32>()
            .ok()
            .map(|v| v / 1000.0)
    } else if value.ends_with('s') {
        value[..value.len() - 1].parse::<f32>().ok()
    } else {
        None
    }
}

/// The alignment keyword of a `justify-items` / `justify-self` value, without
/// the `safe` / `unsafe` / `legacy` modifiers (`safe center` → `center`).
pub(crate) fn justify_keyword(value: &str) -> &str {
    value
        .split_whitespace()
        .rfind(|t| !matches!(*t, "safe" | "unsafe" | "legacy"))
        .unwrap_or("")
}

/// The two halves of a `place-*` shorthand: the block-axis value, then the
/// inline-axis value, which repeats the first when only one is given. A
/// value can be two or three words (`first baseline`, `safe center`,
/// `unsafe last baseline`), so the split is after the first whole value.
pub(crate) fn place_pair(value: &str) -> (&str, &str) {
    let value = value.trim();
    let mut end = 0;
    let mut words = value.split_whitespace().peekable();
    while let Some(word) = words.next() {
        end = word.as_ptr() as usize - value.as_ptr() as usize + word.len();
        let more = matches!(word, "safe" | "unsafe")
            || (matches!(word, "first" | "last") && words.peek() == Some(&"baseline"));
        if !more {
            break;
        }
    }
    let (block, inline) = (value[..end].trim(), value[end..].trim());
    (block, if inline.is_empty() { block } else { inline })
}

/// Parse a CSS timing function.
/// `flex-basis` value: `auto`, `content`, a length, or a percentage.
/// Whether a `flex` shorthand token is a valid `flex-basis`: `auto`, a
/// `*-content` keyword, a length, or a math / `fit-content()` function.
/// The ones `parse_flex_basis` cannot resolve yet still make the
/// declaration valid, so its grow and shrink apply.
pub(crate) fn is_flex_basis_value(token: &str) -> bool {
    let lower = token.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "auto" | "content" | "min-content" | "max-content" | "fit-content"
    ) || (lower.ends_with(')')
        && ["calc(", "min(", "max(", "clamp(", "fit-content("]
            .iter()
            .any(|f| lower.starts_with(f)))
        || parse_length(token).is_some()
}

/// `flex: none | [ <grow> <shrink>? || <basis> ]` (css-flexbox-1 §7.1.1).
///
/// The two factors sit next to each other and the basis goes either side of
/// them, so `10px 2 3` is valid and `2 10px 3` is not. Two rules the naive
/// positional read got wrong (hiwave-windows #66): `flex: <number>` sets the
/// basis to `0%`, which is what makes `flex: 1` divide the container instead
/// of sizing to content (the same in a row or a definite column, `content`
/// in an auto-height column, where a percentage has nothing to resolve
/// against); and a second value that is not a bare number is the basis, not
/// a shrink of 200.
pub(crate) fn parse_flex_shorthand(value: &str) -> Option<(f32, f32, rustkit_css::FlexBasis)> {
    use rustkit_css::FlexBasis;
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some((0.0, 0.0, FlexBasis::Auto));
    }
    // Split outside parentheses: `calc(50% - 10px)` is one basis, not three
    // junk tokens.
    let parts = split_top_level_whitespace(value);
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut factors: Vec<f32> = Vec::new();
    let mut basis = None;
    let mut basis_after_factor = false;
    for part in parts {
        match part.parse::<f32>() {
            Ok(n) if !n.is_finite() || n < 0.0 => return None,
            // A third bare number is a basis only when it is a unitless `0`
            // (`flex: 1 1 0`); `1 2 3` is invalid.
            Ok(n) if factors.len() == 2 => {
                if n != 0.0 || basis.is_some() {
                    return None;
                }
                basis = Some(parse_flex_basis(part));
            }
            // A basis has come between the two factors: `2 10px 3`.
            Ok(_) if basis_after_factor => return None,
            Ok(n) => factors.push(n),
            Err(_) => {
                if basis.is_some() || part.starts_with('-') || !is_flex_basis_value(part) {
                    return None;
                }
                basis_after_factor = !factors.is_empty();
                basis = Some(parse_flex_basis(part));
            }
        }
    }
    match (factors.as_slice(), basis) {
        // A lone basis: `flex: 10px`, `flex: auto`.
        ([], Some(basis)) => Some((1.0, 1.0, basis)),
        ([grow], basis) => Some((*grow, 1.0, basis.unwrap_or(FlexBasis::Percent(0.0)))),
        ([grow, shrink], basis) => {
            Some((*grow, *shrink, basis.unwrap_or(FlexBasis::Percent(0.0))))
        }
        _ => None,
    }
}

pub(crate) fn parse_flex_basis(value: &str) -> rustkit_css::FlexBasis {
    let v = value.trim();
    if v.eq_ignore_ascii_case("auto") {
        return rustkit_css::FlexBasis::Auto;
    }
    if v.eq_ignore_ascii_case("content") {
        return rustkit_css::FlexBasis::Content;
    }
    match parse_length(v) {
        Some(rustkit_css::Length::Px(px)) => rustkit_css::FlexBasis::Length(px),
        Some(rustkit_css::Length::Percent(pct)) => rustkit_css::FlexBasis::Percent(pct),
        // A unitless `0` is a length (`flex: 1 1 0`, `flex-basis: 0`).
        // Falling to Auto sized the item to its content, so two basis-0
        // siblings split the free space unevenly.
        Some(rustkit_css::Length::Zero) => rustkit_css::FlexBasis::Length(0.0),
        // Same 16px root the rest of the cascade assumes for rem.
        Some(rustkit_css::Length::Rem(rem)) => rustkit_css::FlexBasis::Length(rem * rustkit_css::root_font_px()),
        // `calc(25% - 1rem)`, `2em`, `10vw`: kept as a sum and resolved at
        // layout. Falling to Auto sized the item to its content.
        Some(
            l @ (rustkit_css::Length::Calc(_)
            | rustkit_css::Length::Em(_)
            | rustkit_css::Length::Vw(_)
            | rustkit_css::Length::Vh(_)
            | rustkit_css::Length::Vmin(_)
            | rustkit_css::Length::Vmax(_)),
        ) => match l.to_calc_sum() {
            Some(sum) => rustkit_css::FlexBasis::Calc(sum),
            None => rustkit_css::FlexBasis::Auto,
        },
        _ => rustkit_css::FlexBasis::Auto,
    }
}

pub(crate) fn parse_timing_function(value: &str) -> rustkit_css::TimingFunction {
    let value = value.trim();
    match value {
        "ease" => rustkit_css::TimingFunction::Ease,
        "linear" => rustkit_css::TimingFunction::Linear,
        "ease-in" => rustkit_css::TimingFunction::EaseIn,
        "ease-out" => rustkit_css::TimingFunction::EaseOut,
        "ease-in-out" => rustkit_css::TimingFunction::EaseInOut,
        "step-start" => rustkit_css::TimingFunction::StepStart,
        "step-end" => rustkit_css::TimingFunction::StepEnd,
        _ if value.starts_with("cubic-bezier(") => {
            // Parse cubic-bezier(x1, y1, x2, y2)
            let inner = value
                .trim_start_matches("cubic-bezier(")
                .trim_end_matches(')');
            let parts: Vec<f32> = inner
                .split(',')
                .filter_map(|s| s.trim().parse().ok())
                .collect();
            if parts.len() == 4 {
                rustkit_css::TimingFunction::CubicBezier(parts[0], parts[1], parts[2], parts[3])
            } else {
                rustkit_css::TimingFunction::Ease
            }
        }
        _ if value.starts_with("steps(") => {
            // Parse steps(count, jump-start|jump-end)
            let inner = value.trim_start_matches("steps(").trim_end_matches(')');
            let parts: Vec<&str> = inner.split(',').map(|s| s.trim()).collect();
            if let Some(count) = parts.first().and_then(|s| s.parse::<u32>().ok()) {
                let jump_start = parts
                    .get(1)
                    .map(|s| *s == "jump-start" || *s == "start")
                    .unwrap_or(false);
                rustkit_css::TimingFunction::Steps(count, jump_start)
            } else {
                rustkit_css::TimingFunction::StepEnd
            }
        }
        _ => rustkit_css::TimingFunction::Ease,
    }
}
