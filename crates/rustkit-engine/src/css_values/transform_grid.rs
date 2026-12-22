use crate::*;

/// Parse a CSS transform value into a TransformList.
pub(crate) fn parse_transform(value: &str) -> Option<rustkit_css::TransformList> {
    // Function names, units and keywords all ignore case.
    let value = value.trim().to_ascii_lowercase();
    // `transform` does not inherit, so these all mean its initial value.
    if matches!(value.as_str(), "none" | "initial" | "unset" | "revert" | "revert-layer") {
        return Some(rustkit_css::TransformList::none());
    }

    let mut ops = Vec::new();
    let mut remaining = value.as_str();

    // One function the parser does not take refuses the whole declaration.
    while !remaining.is_empty() {
        let paren_pos = remaining.find('(')?;
        let func_name = &remaining[..paren_pos];
        let after_paren = &remaining[paren_pos + 1..];
        let close_pos = find_matching_paren(after_paren)?;
        ops.push(parse_transform_op(func_name, &after_paren[..close_pos])?);
        remaining = after_paren[close_pos + 1..].trim_start();
    }

    if ops.is_empty() {
        None
    } else {
        Some(rustkit_css::TransformList { ops })
    }
}

/// `translate: none | <length-percentage> [<length-percentage> <length>?]?`.
/// `Some(None)` is `none`; `None` is invalid. The painter is 2D: with no
/// perspective a z moves nothing on the page's plane.
/// Whether a `will-change` value names a property that holds a fixed box.
/// `None` is an invalid value, which leaves the earlier declaration in place.
pub(crate) fn will_change_holds_fixed(value: &str) -> Option<bool> {
    let value = value.trim().to_ascii_lowercase();
    if value == "auto" {
        return Some(false);
    }
    let mut holds = false;
    for name in value.split(',').map(str::trim) {
        if name.is_empty() || name.contains(char::is_whitespace) || name == "auto" {
            return None;
        }
        holds |= matches!(
            name,
            "transform"
                | "-webkit-transform"
                | "translate"
                | "scale"
                | "rotate"
                | "perspective"
                | "filter"
                | "backdrop-filter"
                | "contain"
                | "transform-style"
        );
    }
    Some(holds)
}

/// Whether a valid `will-change` value names a property that makes a stacking
/// context and no containing block (Chromium 143, `sticky_ctx_probe.mjs`).
pub(crate) fn will_change_stacks(value: &str) -> bool {
    value.to_ascii_lowercase().split(',').map(str::trim).any(|name| {
        matches!(
            name,
            "opacity"
                | "clip-path"
                | "-webkit-clip-path"
                | "mask"
                | "-webkit-mask"
                | "mask-image"
                | "-webkit-mask-image"
                | "isolation"
                | "mix-blend-mode"
                | "view-transition-name"
                | "z-index"
                | "position"
        )
    })
}

pub(crate) fn set_stacks(style: &mut ComputedStyle, bit: u8, on: bool) {
    if on {
        style.stacks |= bit;
    } else {
        style.stacks &= !bit;
    }
}

/// The `ComputedStyle::stacks` bit of a declaration and whether it is set.
/// `None` is an invalid value, which leaves the earlier declaration in place.
pub(crate) fn stacks_declaration(property: &str, value: &str) -> Option<(u8, bool)> {
    let value = value.trim().to_ascii_lowercase();
    match property {
        "isolation" => match value.as_str() {
            "isolate" => Some((rustkit_css::STACKS_ISOLATION, true)),
            "auto" => Some((rustkit_css::STACKS_ISOLATION, false)),
            _ => None,
        },
        "mix-blend-mode" => match value.as_str() {
            "normal" => Some((rustkit_css::STACKS_BLEND, false)),
            "multiply" | "screen" | "overlay" | "darken" | "lighten" | "color-dodge" | "color-burn" | "hard-light"
            | "soft-light" | "difference" | "exclusion" | "hue" | "saturation" | "color" | "luminosity"
            | "plus-lighter" => Some((rustkit_css::STACKS_BLEND, true)),
            _ => None,
        },
        "perspective" => {
            if value == "none" {
                Some((rustkit_css::STACKS_PERSPECTIVE, false))
            } else if !value.starts_with('-') && parse_length(&value).is_some() {
                Some((rustkit_css::STACKS_PERSPECTIVE, true))
            } else {
                None
            }
        }
        "transform-style" => match value.as_str() {
            "preserve-3d" => Some((rustkit_css::STACKS_PRESERVE_3D, true)),
            "flat" => Some((rustkit_css::STACKS_PRESERVE_3D, false)),
            _ => None,
        },
        "content-visibility" => match value.as_str() {
            "auto" | "hidden" => Some((rustkit_css::STACKS_CONTENT_VISIBILITY, true)),
            "visible" => Some((rustkit_css::STACKS_CONTENT_VISIBILITY, false)),
            _ => None,
        },
        "view-transition-name" => {
            let starts_as_ident = value.starts_with(|c: char| c.is_ascii_alphabetic() || c == '-' || c == '_');
            if value == "none" || value == "auto" {
                Some((rustkit_css::STACKS_VIEW_TRANSITION, false))
            } else if starts_as_ident && !value.contains(char::is_whitespace) {
                Some((rustkit_css::STACKS_VIEW_TRANSITION, true))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Whether a `contain` value holds a fixed box. `None` is an invalid value:
/// a keyword it does not know, or one given twice.
pub(crate) fn contain_holds_fixed(value: &str) -> Option<bool> {
    let value = value.trim().to_ascii_lowercase();
    if value == "none" {
        return Some(false);
    }
    if matches!(value.as_str(), "strict" | "content") {
        return Some(true);
    }
    let words: Vec<&str> = value.split_whitespace().collect();
    for (i, word) in words.iter().enumerate() {
        if !matches!(*word, "size" | "inline-size" | "layout" | "style" | "paint") || words[..i].contains(word) {
            return None;
        }
    }
    if words.is_empty() || (words.contains(&"size") && words.contains(&"inline-size")) {
        return None;
    }
    Some(words.contains(&"paint") || words.contains(&"layout"))
}

pub(crate) fn parse_individual_translate(value: &str) -> Option<Option<rustkit_css::TransformOp>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let parts = split_outside_functions(value);
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let x = parse_length(parts[0])?;
    let y = match parts.get(1) {
        Some(p) => parse_length(p)?,
        None => rustkit_css::Length::Zero,
    };
    // The depth is a `<length>`: no percentage, even inside a function, no keyword,
    // and no number but zero.
    if let Some(z) = parts.get(2) {
        if z.contains('%')
            || z.parse::<f32>().is_ok_and(|n| n != 0.0)
            || matches!(parse_length(z)?, rustkit_css::Length::Auto | rustkit_css::Length::FitContent)
        {
            return None;
        }
    }
    Some(Some(rustkit_css::TransformOp::Translate(x, y)))
}

/// The parts of a value between the white space outside functions:
/// `0px calc(-100% - 1px)` is two.
pub(crate) fn split_outside_functions(value: &str) -> Vec<&str> {
    let (mut depth, mut start, mut parts) = (0, None, Vec::new());
    for (i, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        match (ch.is_whitespace() && depth == 0, start) {
            (true, Some(from)) => {
                parts.push(&value[from..i]);
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(from) = start {
        parts.push(&value[from..]);
    }
    parts
}

/// `rotate: none | <angle> | z <angle>` (the 2D forms). Other axes are 3D
/// and dropped.
pub(crate) fn parse_individual_rotate(value: &str) -> Option<Option<rustkit_css::TransformOp>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let parts: Vec<&str> = value.split_whitespace().collect();
    let angle = match parts.as_slice() {
        [a] => parse_angle(a)?,
        [axis, a] | [a, axis] if axis.eq_ignore_ascii_case("z") => parse_angle(a)?,
        _ => return None,
    };
    Some(Some(rustkit_css::TransformOp::Rotate(angle)))
}

/// `scale: none | [<number> | <percentage>]{1,3}`. One value scales both
/// axes; a z other than 1 is 3D and dropped.
pub(crate) fn parse_individual_scale(value: &str) -> Option<Option<rustkit_css::TransformOp>> {
    fn factor(s: &str) -> Option<f32> {
        match s.strip_suffix('%') {
            Some(p) => p.trim().parse::<f32>().ok().map(|v| v / 100.0),
            None => s.parse::<f32>().ok(),
        }
    }
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let sx = factor(parts[0])?;
    let sy = match parts.get(1) {
        Some(p) => factor(p)?,
        None => sx,
    };
    if let Some(z) = parts.get(2) {
        if factor(z)? != 1.0 {
            return None;
        }
    }
    Some(Some(rustkit_css::TransformOp::Scale(sx, sy)))
}

/// Parse a single transform operation. The painter is 2D: with no perspective
/// a 3D function flattens onto the page, keeping what it does to x and y, and
/// `perspective()` moves nothing on the page's plane. What perspective does to
/// a depth is not kept.
pub(crate) fn parse_transform_op(func: &str, args: &str) -> Option<rustkit_css::TransformOp> {
    use rustkit_css::TransformOp as Op;

    /// The commas at this level: `translate(calc(1px + min(2px, 3px)), 0)`.
    fn split_args(args: &str) -> Vec<&str> {
        let (mut depth, mut start, mut parts) = (0, 0, Vec::new());
        for (i, ch) in args.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(args[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(args[start..].trim());
        parts
    }
    /// `<number> | <percentage>`.
    fn factor(s: &str) -> Option<f32> {
        if let Some(math) = transform_math(s) {
            return match math {
                (v, TransformMathKind::Number) => Some(v),
                (v, TransformMathKind::Percent) => Some(v / 100.0),
                (_, TransformMathKind::Angle) => None,
            };
        }
        match s.strip_suffix('%') {
            Some(p) => css_number(p).map(|v| v / 100.0),
            None => css_number(s),
        }
    }
    /// `<angle> | 0`: a bare number other than zero is not an angle here, nor
    /// is a math function that comes to a number.
    fn angle(s: &str) -> Option<f32> {
        if let Some(math) = transform_math(s) {
            return match math {
                (v, TransformMathKind::Angle) => Some(if v.is_finite() { v } else { 0.0 }),
                _ => None,
            };
        }
        match css_number(s) {
            Some(n) => (n == 0.0).then_some(0.0),
            None => css_angle(s),
        }
    }
    /// `<length-percentage>`: a bare number other than zero is not a length,
    /// and `inf` or `nan` before a unit is no number.
    fn length(s: &str) -> Option<rustkit_css::Length> {
        if s.trim_start_matches(['+', '-']).starts_with(['i', 'n']) {
            return None;
        }
        match s.parse::<f32>() {
            Ok(n) if n != 0.0 => None,
            _ => parse_length(s),
        }
    }
    /// A length with no percentage: a depth has no box side to be a part of.
    /// One inside `calc()` refuses it even if it sums to nothing, and a `calc()`
    /// that comes to a number is no length.
    fn depth(s: &str) -> Option<()> {
        if s.contains('%') || matches!(transform_math(s), Some((_, TransformMathKind::Number))) {
            return None;
        }
        length(s).map(|_| ())
    }
    fn number(s: &str) -> Option<f32> {
        match transform_math(s) {
            Some((v, TransformMathKind::Number)) => Some(v),
            Some(_) => None,
            None => css_number(s),
        }
    }
    let still = || Op::Translate(rustkit_css::Length::Zero, rustkit_css::Length::Zero);

    let func = func.to_ascii_lowercase();
    let parts = split_args(args);
    match (func.as_str(), parts.as_slice()) {
        ("translate", [x]) => Some(Op::Translate(length(x)?, rustkit_css::Length::Zero)),
        ("translate", [x, y]) => Some(Op::Translate(length(x)?, length(y)?)),
        ("translatex", [x]) => Some(Op::TranslateX(length(x)?)),
        ("translatey", [y]) => Some(Op::TranslateY(length(y)?)),
        ("translatez", [z]) => {
            depth(z)?;
            Some(still())
        }
        ("translate3d", [x, y, z]) => {
            depth(z)?;
            Some(Op::Translate(length(x)?, length(y)?))
        }
        ("scale", [s]) => {
            let s = factor(s)?;
            Some(Op::Scale(s, s))
        }
        ("scale", [x, y]) => Some(Op::Scale(factor(x)?, factor(y)?)),
        ("scalex", [s]) => Some(Op::ScaleX(factor(s)?)),
        ("scaley", [s]) => Some(Op::ScaleY(factor(s)?)),
        ("scalez", [s]) => {
            factor(s)?;
            Some(still())
        }
        ("scale3d", [x, y, z]) => {
            factor(z)?;
            Some(Op::Scale(factor(x)?, factor(y)?))
        }
        ("rotate" | "rotatez", [a]) => Some(Op::Rotate(angle(a)?)),
        ("rotatex", [a]) => Some(Op::ScaleY(angle(a)?.to_radians().cos())),
        ("rotatey", [a]) => Some(Op::ScaleX(angle(a)?.to_radians().cos())),
        ("rotate3d", [x, y, z, a]) => {
            let (x, y, z) = (number(x)?, number(y)?, number(z)?);
            let a = angle(a)?.to_radians();
            let length = (x * x + y * y + z * z).sqrt();
            if length == 0.0 {
                return Some(still());
            }
            let (x, y, z) = (x / length, y / length, z / length);
            let (sin, cos) = a.sin_cos();
            let turn = 1.0 - cos;
            Some(Op::Matrix(
                cos + x * x * turn,
                y * x * turn + z * sin,
                x * y * turn - z * sin,
                cos + y * y * turn,
                0.0,
                0.0,
            ))
        }
        ("skew", [x]) => Some(Op::Skew(angle(x)?, 0.0)),
        ("skew", [x, y]) => Some(Op::Skew(angle(x)?, angle(y)?)),
        ("skewx", [a]) => Some(Op::SkewX(angle(a)?)),
        ("skewy", [a]) => Some(Op::SkewY(angle(a)?)),
        ("matrix", [a, b, c, d, e, f]) => Some(Op::Matrix(
            number(a)?,
            number(b)?,
            number(c)?,
            number(d)?,
            number(e)?,
            number(f)?,
        )),
        ("matrix3d", m) if m.len() == 16 => {
            let n = m.iter().map(|v| number(v)).collect::<Option<Vec<f32>>>()?;
            Some(Op::Matrix(n[0], n[1], n[4], n[5], n[12], n[13]))
        }
        ("perspective", [p]) => {
            if *p != "none" {
                depth(p)?;
                // A plain negative is refused by its sign, in any unit. A math
                // function is clamped to zero when used, not refused.
                let digits = p.trim_end_matches(|c: char| c.is_ascii_alphabetic());
                if css_number(digits).is_some_and(|n| n < 0.0) {
                    return None;
                }
            }
            Some(still())
        }
        _ => None,
    }
}

/// A CSS `<number>`, which `f32`'s own parser is wider than: no `inf`, no
/// `nan`, no `5.`. Too large for an `f32` is the largest one.
pub(crate) fn css_number(s: &str) -> Option<f32> {
    let plain = s.ends_with(|c: char| c.is_ascii_digit())
        && !s.contains(".e")
        && s.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e'));
    if !plain {
        return None;
    }
    s.parse::<f32>().ok().map(|v| v.clamp(-f32::MAX, f32::MAX))
}

/// `parse_angle` for a value with a unit and a CSS `<number>` before it.
pub(crate) fn css_angle(s: &str) -> Option<f32> {
    let digits = s.strip_suffix("grad").or(s.strip_suffix("turn")).or(s.strip_suffix("deg")).or(s.strip_suffix("rad"))?;
    css_number(digits)?;
    parse_angle(s)
}

/// What a math function in a transform comes to.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TransformMathKind {
    Number,
    /// In degrees.
    Angle,
    Percent,
}

/// The value of `calc()`, `min()`, `max()` or `clamp()` over numbers, angles
/// and percentages, in lower case, for the places a transform takes a number
/// or an angle. Lengths go to `parse_length`. `None` when `s` is not one, or
/// its types do not add up.
pub(crate) fn transform_math(s: &str) -> Option<(f32, TransformMathKind)> {
    use TransformMathKind::{Angle, Number, Percent};

    fn sum(r: &mut &str) -> Option<(f32, TransformMathKind)> {
        let (mut value, kind) = product(r)?;
        loop {
            let after = r.trim_start();
            // `+` and `-` need white space on both sides.
            let spaced = after.len() < r.len() && after.get(1..).is_some_and(|tail| tail.starts_with(char::is_whitespace));
            let sign = match after.chars().next() {
                Some('+') if spaced => 1.0,
                Some('-') if spaced => -1.0,
                _ => return Some((value, kind)),
            };
            *r = &after[1..];
            let (next, next_kind) = product(r)?;
            if next_kind != kind {
                return None;
            }
            value += sign * next;
        }
    }
    fn product(r: &mut &str) -> Option<(f32, TransformMathKind)> {
        let (mut value, mut kind) = unit(r)?;
        loop {
            let after = r.trim_start();
            match after.chars().next() {
                Some('*') => {
                    *r = &after[1..];
                    let (next, next_kind) = unit(r)?;
                    kind = match (kind, next_kind) {
                        (k, Number) => k,
                        (Number, k) => k,
                        _ => return None,
                    };
                    value *= next;
                }
                Some('/') => {
                    *r = &after[1..];
                    let (next, next_kind) = unit(r)?;
                    if next_kind != Number {
                        return None;
                    }
                    value /= next;
                }
                _ => return Some((value, kind)),
            }
        }
    }
    fn unit(r: &mut &str) -> Option<(f32, TransformMathKind)> {
        *r = r.trim_start();
        if let Some(inner) = r.strip_prefix('(') {
            *r = inner;
            let value = sum(r)?;
            *r = r.trim_start().strip_prefix(')')?;
            return Some(value);
        }
        if let Some(value) = function(r) {
            return value;
        }
        let end = r.find(|c: char| c.is_whitespace() || matches!(c, ')' | ',' | '*' | '/')).unwrap_or(r.len());
        let (token, rest) = r.split_at(end);
        *r = rest;
        if let Some(percent) = token.strip_suffix('%') {
            return Some((css_number(percent)?, Percent));
        }
        match css_number(token) {
            Some(number) => Some((number, Number)),
            None => Some((css_angle(token)?, Angle)),
        }
    }
    /// `Some` when `r` starts with a math function; inside, `None` when it is bad.
    fn function(r: &mut &str) -> Option<Option<(f32, TransformMathKind)>> {
        let open = r.find('(')?;
        let name = &r[..open];
        if !matches!(name, "calc" | "min" | "max" | "clamp") {
            return None;
        }
        let mut inner = &r[open + 1..];
        let mut args = Vec::new();
        loop {
            let Some(arg) = sum(&mut inner) else {
                return Some(None);
            };
            args.push(arg);
            let after = inner.trim_start();
            match after.chars().next() {
                Some(',') => inner = &after[1..],
                Some(')') => {
                    inner = &after[1..];
                    break;
                }
                _ => return Some(None),
            }
        }
        *r = inner;
        let kind = args[0].1;
        if args.iter().any(|arg| arg.1 != kind) {
            return Some(None);
        }
        let values: Vec<f32> = args.iter().map(|arg| arg.0).collect();
        let value = match (name, values.as_slice()) {
            ("calc", [v]) => *v,
            ("min", all) => all.iter().copied().fold(f32::INFINITY, f32::min),
            ("max", all) => all.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            ("clamp", [low, v, high]) => v.min(*high).max(*low),
            _ => return Some(None),
        };
        Some(Some((value, kind)))
    }

    let mut rest = s;
    let value = function(&mut rest)?;
    if !rest.trim().is_empty() {
        return None;
    }
    value
}

/// Parse a CSS angle value (e.g., "45deg", "1rad", "0.5turn") into degrees.
pub(crate) fn parse_angle(value: &str) -> Option<f32> {
    let value = value.trim();
    // LONGEST SUFFIX FIRST. `grad` ends with `rad`, so testing `rad` first
    // swallows every gradian angle: "200grad" matched the rad arm, lost three
    // characters instead of four, failed to parse, and returned None — while
    // the grad arm below sat unreachable, looking like support. Silent None,
    // not a wrong number: rotate(200grad) simply did not rotate.
    //
    // Same shape as rem-before-em. Any new unit whose suffix ends with an
    // existing one goes ABOVE it, and the round-trip test below is what
    // catches it if this comment is not read.
    if value.ends_with("grad") {
        value[..value.len() - 4]
            .parse::<f32>()
            .ok()
            .map(|g| g * 0.9)
    } else if value.ends_with("turn") {
        value[..value.len() - 4]
            .parse::<f32>()
            .ok()
            .map(|t| t * 360.0)
    } else if value.ends_with("deg") {
        value[..value.len() - 3].parse().ok()
    } else if value.ends_with("rad") {
        value[..value.len() - 3]
            .parse::<f32>()
            .ok()
            .map(|r| r.to_degrees())
    } else {
        // Try parsing as number (defaults to degrees)
        value.parse().ok()
    }
}

/// Parse transform-origin value.
pub(crate) fn parse_transform_origin(value: &str) -> Option<rustkit_css::TransformOrigin> {
    let parts: Vec<&str> = value.split_whitespace().collect();

    let parse_component = |s: &str| -> Option<rustkit_css::Length> {
        match s {
            "left" => Some(rustkit_css::Length::Percent(0.0)),
            "center" => Some(rustkit_css::Length::Percent(50.0)),
            "right" => Some(rustkit_css::Length::Percent(100.0)),
            "top" => Some(rustkit_css::Length::Percent(0.0)),
            "bottom" => Some(rustkit_css::Length::Percent(100.0)),
            _ => parse_length(s),
        }
    };

    match parts.len() {
        1 => {
            let x = parse_component(parts[0])?;
            Some(rustkit_css::TransformOrigin {
                x,
                y: rustkit_css::Length::Percent(50.0),
            })
        }
        2 | 3 => {
            let x = parse_component(parts[0])?;
            let y = parse_component(parts[1])?;
            Some(rustkit_css::TransformOrigin { x, y })
        }
        _ => None,
    }
}

/// Split a track-list value at top-level whitespace, keeping function
/// arguments (`minmax(150px, 1fr)`, `repeat(auto-fit, ...)`) and bracketed
/// line names (`[full-start]`) together as single tokens.
pub(crate) fn split_track_list(value: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, ch) in value.char_indices() {
        match ch {
            '(' | '[' => {
                depth += 1;
                if start.is_none() {
                    start = Some(i);
                }
            }
            ')' | ']' => {
                depth -= 1;
            }
            c if c.is_whitespace() && depth <= 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&value[s..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(s) = start {
        tokens.push(&value[s..]);
    }
    tokens
}

/// Parse a space-separated list of track sizes with optional `[line names]`
/// before each track (css-grid-1 §7.2.1). Line names attach to the next
/// track; a trailing group is returned separately.
pub(crate) fn parse_track_list(value: &str) -> (Vec<rustkit_css::TrackDefinition>, Vec<String>) {
    let mut tracks = Vec::new();
    let mut pending_names: Vec<String> = Vec::new();
    for token in split_track_list(value) {
        if let Some(names) = token.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            pending_names.extend(names.split_whitespace().map(|n| n.to_string()));
            continue;
        }
        if let Some(size) = parse_track_size(token) {
            tracks.push(rustkit_css::TrackDefinition {
                size,
                line_names: std::mem::take(&mut pending_names),
            });
        }
    }
    (tracks, pending_names)
}

/// Parse a grid-template-columns or grid-template-rows value.
///
/// Supports explicit track sizes, `[line names]`, `repeat(N, <tracks>)`
/// (expanded inline) and `repeat(auto-fill | auto-fit, <tracks>)`, which is
/// handed to layout as a `TrackRepeat` so the repetition count is computed
/// against the container's actual size (css-grid-1 §7.2.3.2). It used to be
/// hardcoded to 4 repetitions regardless of width, which is why
/// `repeat(auto-fit, minmax(150px, 1fr))` in a 622px container produced four
/// 150px columns (Chrome: three of 199.3px).
pub(crate) fn parse_grid_template(value: &str) -> Option<rustkit_css::GridTemplate> {
    let value = value.trim();

    if value == "none" || value.is_empty() {
        return Some(rustkit_css::GridTemplate::none());
    }

    // SUBGRID (CSS Grid 2 §9.2): `subgrid <line-name-list>?`. Each `[...]`
    // group names one line of the subgrid, from its first. `repeat()` in
    // the list is not read (the declaration is dropped, as before).
    if let Some(rest) = value.strip_prefix("subgrid") {
        if !(rest.is_empty() || rest.starts_with([' ', '\t', '\n', '['])) {
            return None;
        }
        let mut lines: Vec<Vec<String>> = Vec::new();
        let mut rest = rest.trim();
        while !rest.is_empty() {
            let open = rest.strip_prefix('[')?;
            let close = open.find(']')?;
            lines.push(open[..close].split_whitespace().map(str::to_string).collect());
            rest = open[close + 1..].trim_start();
        }
        return Some(rustkit_css::GridTemplate { subgrid: Some(lines), ..Default::default() });
    }

    let mut tracks: Vec<rustkit_css::TrackDefinition> = Vec::new();
    let mut repeats: Vec<(usize, rustkit_css::TrackRepeat)> = Vec::new();
    let mut pending_names: Vec<String> = Vec::new();

    for token in split_track_list(value) {
        if let Some(names) = token.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            pending_names.extend(names.split_whitespace().map(|n| n.to_string()));
            continue;
        }

        if let Some(after_repeat) = token.strip_prefix("repeat(") {
            let Some(close_paren) = find_matching_paren(after_repeat) else {
                continue;
            };
            let repeat_content = &after_repeat[..close_paren];
            let Some(comma_pos) = repeat_content.find(',') else {
                continue;
            };
            let count_str = repeat_content[..comma_pos].trim();
            let track_str = repeat_content[comma_pos + 1..].trim();

            let (mut repeat_tracks, trailing) = parse_track_list(track_str);
            if repeat_tracks.is_empty() {
                continue;
            }
            // Names pending before the repeat() lead its first track.
            if !pending_names.is_empty() {
                let mut names = std::mem::take(&mut pending_names);
                names.append(&mut repeat_tracks[0].line_names);
                repeat_tracks[0].line_names = names;
            }
            // A trailing name group inside the repeat leads whatever follows.
            pending_names = trailing;

            match count_str {
                "auto-fill" => {
                    repeats.push((
                        tracks.len(),
                        rustkit_css::TrackRepeat::AutoFill(repeat_tracks),
                    ));
                }
                "auto-fit" => {
                    repeats.push((
                        tracks.len(),
                        rustkit_css::TrackRepeat::AutoFit(repeat_tracks),
                    ));
                }
                _ => {
                    if let Ok(count) = count_str.parse::<u32>() {
                        for _ in 0..count {
                            tracks.extend(repeat_tracks.iter().cloned());
                        }
                    }
                }
            }
            continue;
        }

        if let Some(track_size) = parse_track_size(token) {
            tracks.push(rustkit_css::TrackDefinition {
                size: track_size,
                line_names: std::mem::take(&mut pending_names),
            });
        }
    }

    if tracks.is_empty() && repeats.is_empty() {
        return None;
    }

    Some(rustkit_css::GridTemplate {
        tracks,
        repeats,
        final_line_names: pending_names,
        subgrid: None,
    })
}

/// Find the position of the matching closing parenthesis.
pub(crate) fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse a single track size (e.g., "1fr", "100px", "auto", "minmax(...)").
pub(crate) fn parse_track_size(value: &str) -> Option<rustkit_css::TrackSize> {
    let value = value.trim();

    if value == "auto" {
        return Some(rustkit_css::TrackSize::Auto);
    }

    if value == "min-content" {
        return Some(rustkit_css::TrackSize::MinContent);
    }

    if value == "max-content" {
        return Some(rustkit_css::TrackSize::MaxContent);
    }

    // Check for fr unit
    if let Some(fr_str) = value.strip_suffix("fr") {
        if let Ok(fr) = fr_str.trim().parse::<f32>() {
            return Some(rustkit_css::TrackSize::Fr(fr));
        }
    }

    // Check for px unit
    if let Some(px_str) = value.strip_suffix("px") {
        if let Ok(px) = px_str.trim().parse::<f32>() {
            return Some(rustkit_css::TrackSize::Px(px));
        }
    }

    // Check for percent
    if let Some(pct_str) = value.strip_suffix('%') {
        if let Ok(pct) = pct_str.trim().parse::<f32>() {
            return Some(rustkit_css::TrackSize::Percent(pct));
        }
    }

    // Check for minmax()
    if value.starts_with("minmax(") {
        if let Some(close) = find_matching_paren(&value[7..]) {
            let content = &value[7..7 + close];
            if let Some(comma) = content.find(',') {
                let min_str = content[..comma].trim();
                let max_str = content[comma + 1..].trim();
                // `minmax()` takes breadths (CSS Grid 1 §7.2.1): another `minmax()` or a
                // `fit-content()` inside it does not parse (Chrome 148 alike).
                let track_fn = |s: &str| s.starts_with("minmax(") || s.starts_with("fit-content(");
                if track_fn(min_str) || track_fn(max_str) {
                    return None;
                }
                if let (Some(min), Some(max)) =
                    (parse_track_size(min_str), parse_track_size(max_str))
                {
                    return Some(rustkit_css::TrackSize::MinMax(Box::new(min), Box::new(max)));
                }
            }
        }
    }

    // Check for fit-content()
    if value.starts_with("fit-content(") {
        if let Some(close) = find_matching_paren(&value[12..]) {
            let content = &value[12..12 + close];
            if let Some(length) = parse_length(content) {
                return Some(rustkit_css::TrackSize::FitContent(
                    length.to_px(16.0, rustkit_css::root_font_px(), 0.0),
                ));
            }
        }
    }

    // Any other fixed length. A unitless `0` and `rem` were dropped here, so
    // wikipedia's `minmax(0,1fr)` and `12.25rem` columns never parsed. `rem`
    // assumes the 16px root, as `fit-content()` and `flex-basis` do.
    match parse_length(value)? {
        // A bare `0` parses to `Px(0.0)` (CH2.B14); `Zero` kept for safety.
        rustkit_css::Length::Px(px) => Some(rustkit_css::TrackSize::Px(px)),
        rustkit_css::Length::Zero => Some(rustkit_css::TrackSize::Px(0.0)),
        rustkit_css::Length::Rem(rem) => Some(rustkit_css::TrackSize::Px(rem * rustkit_css::root_font_px())),
        _ => None,
    }
}

/// A `<custom-ident>` usable as a grid line or area name.
pub(crate) fn is_grid_ident(value: &str) -> bool {
    let mut chars = value.chars();
    let starts_ok = chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '-');
    starts_ok
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        && !matches!(value, "auto" | "span" | "-")
}

/// A grid line `<integer>` written as `calc()` (`calc(10 - 3 + 1)`, with any
/// `var()` already substituted), rounded to the nearest integer, halves up
/// (css-values-4 §10.9).
pub(crate) fn grid_calc_integer(value: &str) -> Option<i32> {
    let n = rustkit_css::parse_calc_number(value)?;
    Some((n + 0.5).floor().clamp(i32::MIN as f32, i32::MAX as f32) as i32)
}

/// `value` split at each `/` outside parentheses, so a `calc(22 / 2)` line
/// stays whole.
pub(crate) fn split_grid_slashes(value: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (i, b) in value.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'/' if depth == 0 => {
                parts.push(value[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(value[start..].trim());
    parts
}

/// Parse a grid line value (e.g., "1", "span 2", "auto").
pub(crate) fn parse_grid_line(value: &str) -> Option<rustkit_css::GridLine> {
    let value = value.trim();

    if value == "auto" {
        return Some(rustkit_css::GridLine::Auto);
    }

    // Check for "span N" / "span <name>"
    if let Some(span_str) = value.strip_prefix("span ") {
        let span_str = span_str.trim();
        if let Ok(span) = span_str.parse::<u32>() {
            return Some(rustkit_css::GridLine::Span(span));
        }
        // `span calc(...)`: a calc() integer is clamped to the span's range.
        if let Some(span) = grid_calc_integer(span_str) {
            return Some(rustkit_css::GridLine::Span(span.max(1) as u32));
        }
        if is_grid_ident(span_str) {
            return Some(rustkit_css::GridLine::SpanName(span_str.to_string()));
        }
    }

    // Try as a number
    if let Ok(num) = value.parse::<i32>() {
        return Some(rustkit_css::GridLine::Number(num));
    }
    if let Some(num) = grid_calc_integer(value) {
        return Some(rustkit_css::GridLine::Number(num));
    }

    // A named line or area. Layout resolves it against the container's
    // line names and `grid-template-areas`; an unknown name auto-places.
    if is_grid_ident(value) {
        return Some(rustkit_css::GridLine::Name(value.to_string()));
    }

    // Anything else (`<integer> <name>` and friends): auto, as before.
    Some(rustkit_css::GridLine::Auto)
}

/// A custom-ident line copies itself into an omitted end slot; anything else
/// leaves the slot `auto` (css-grid-1 §8.4).
pub(crate) fn grid_line_or_auto_copy(line: &rustkit_css::GridLine) -> rustkit_css::GridLine {
    match line {
        rustkit_css::GridLine::Name(_) => line.clone(),
        _ => rustkit_css::GridLine::Auto,
    }
}

/// `grid-area: <line> [/ <line>]{0,3}` → (row-start, column-start, row-end,
/// column-end). `grid-area: header` names the area on all four sides.
pub(crate) fn parse_grid_area(
    value: &str,
) -> Option<(
    rustkit_css::GridLine,
    rustkit_css::GridLine,
    rustkit_css::GridLine,
    rustkit_css::GridLine,
)> {
    let parts = split_grid_slashes(value);
    if parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let lines = parts
        .iter()
        .map(|p| parse_grid_line(p))
        .collect::<Option<Vec<_>>>()?;
    let row_start = lines[0].clone();
    let col_start = lines
        .get(1)
        .cloned()
        .unwrap_or_else(|| grid_line_or_auto_copy(&row_start));
    let row_end = lines
        .get(2)
        .cloned()
        .unwrap_or_else(|| grid_line_or_auto_copy(&row_start));
    let col_end = lines
        .get(3)
        .cloned()
        .unwrap_or_else(|| grid_line_or_auto_copy(&col_start));
    Some((row_start, col_start, row_end, col_end))
}

/// `grid-template` (css-grid-1 §7.4) → (rows, columns, areas).
///
/// - `none` resets all three.
/// - `<rows> / <columns>` sets the two track lists and clears the areas.
/// - `[names]? "<string>" <track-size>? [names]? ... / <columns>` sets the
///   areas from the strings, each string's row from the size after it
///   (`auto` when omitted).
pub(crate) fn parse_grid_template_shorthand(
    value: &str,
) -> Option<(
    rustkit_css::GridTemplate,
    rustkit_css::GridTemplate,
    Option<rustkit_css::GridTemplateAreas>,
)> {
    let value = value.trim();
    if value == "none" {
        return Some((
            rustkit_css::GridTemplate::none(),
            rustkit_css::GridTemplate::none(),
            None,
        ));
    }

    // The top-level `/`, outside strings and brackets.
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut slash = None;
    for (i, ch) in value.char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth -= 1,
            (None, '/') if depth == 0 => {
                slash = Some(i);
                break;
            }
            _ => {}
        }
    }
    let slash = slash?;
    let (rows_part, cols_part) = (value[..slash].trim(), value[slash + 1..].trim());
    let columns = parse_grid_template(cols_part)?;

    if !rows_part.contains(['"', '\'']) {
        return Some((parse_grid_template(rows_part)?, columns, None));
    }

    // Strings form: walk strings, bracketed names and sizes in order.
    let mut strings = String::new();
    let mut tracks: Vec<rustkit_css::TrackDefinition> = Vec::new();
    let mut pending_names: Vec<String> = Vec::new();
    let mut rest = rows_part;
    loop {
        rest = rest.trim_start();
        let Some(first) = rest.chars().next() else {
            break;
        };
        if first == '"' || first == '\'' {
            let close = rest[1..].find(first)? + 1;
            strings.push_str(&rest[..=close]);
            strings.push(' ');
            tracks.push(rustkit_css::TrackDefinition {
                size: rustkit_css::TrackSize::Auto,
                line_names: std::mem::take(&mut pending_names),
            });
            rest = &rest[close + 1..];
            continue;
        }
        // The next token ends at whitespace or a string (brackets and
        // functions kept whole).
        let token_end = {
            let mut depth = 0i32;
            let mut end = rest.len();
            for (i, ch) in rest.char_indices() {
                match ch {
                    '(' | '[' => depth += 1,
                    ')' | ']' => depth -= 1,
                    '"' | '\'' if depth == 0 => {
                        end = i;
                        break;
                    }
                    c if c.is_whitespace() && depth == 0 => {
                        end = i;
                        break;
                    }
                    _ => {}
                }
            }
            end
        };
        let token = &rest[..token_end];
        rest = &rest[token_end..];
        if let Some(names) = token.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            pending_names.extend(names.split_whitespace().map(str::to_string));
            continue;
        }
        // A size belongs to the string just before it, and only once.
        let last = tracks.last_mut()?;
        if last.size != rustkit_css::TrackSize::Auto || !pending_names.is_empty() {
            return None;
        }
        last.size = parse_track_size(token)?;
    }

    let areas = rustkit_css::GridTemplateAreas::parse(&strings)?;
    let rows = rustkit_css::GridTemplate {
        tracks,
        repeats: Vec::new(),
        final_line_names: pending_names,
        subgrid: None,
    };
    Some((rows, columns, Some(areas)))
}

/// Parse a grid-column or grid-row shorthand (e.g., "1 / 3", "span 2").
pub(crate) fn parse_grid_line_shorthand(
    value: &str,
) -> Option<(rustkit_css::GridLine, rustkit_css::GridLine)> {
    let value = value.trim();

    // Check for "start / end" format
    match split_grid_slashes(value)[..] {
        [start_str, end_str] => {
            let start = parse_grid_line(start_str)?;
            let end = parse_grid_line(end_str)?;
            return Some((start, end));
        }
        [_] => {}
        // More than one `/`: an invalid declaration changes nothing.
        _ => return None,
    }

    // Single value: the end is auto, or the same name (`grid-column: nav`).
    let start = parse_grid_line(value)?;
    let end = grid_line_or_auto_copy(&start);
    Some((start, end))
}
