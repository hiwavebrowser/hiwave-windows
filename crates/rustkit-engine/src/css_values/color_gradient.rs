use crate::*;

/// Parse a color value from CSS.
pub(crate) fn parse_color(value: &str) -> Option<rustkit_css::Color> {
    // Delegate to rustkit-css: single source of truth for color parsing.
    // This engine-local copy knew 11 named colors and silently dropped every
    // declaration using any other name (`background-color: coral` painted
    // nothing). Lowercase here because rustkit_css::parse_color matches
    // functional prefixes case-sensitively.
    rustkit_css::parse_color(&value.trim().to_lowercase())
}

/// Parse a CSS gradient value (linear-gradient or radial-gradient).
pub(crate) fn parse_gradient(value: &str) -> Option<rustkit_css::Gradient> {
    let value = value.trim();

    // Linear gradients
    if value.starts_with("linear-gradient(") && value.ends_with(')') {
        return parse_linear_gradient(value, false);
    }
    if value.starts_with("repeating-linear-gradient(") && value.ends_with(')') {
        return parse_linear_gradient(value, true);
    }

    // Radial gradients
    if value.starts_with("radial-gradient(") && value.ends_with(')') {
        return parse_radial_gradient(value, false);
    }
    if value.starts_with("repeating-radial-gradient(") && value.ends_with(')') {
        return parse_radial_gradient(value, true);
    }

    // Conic gradients
    if value.starts_with("conic-gradient(") && value.ends_with(')') {
        return parse_conic_gradient(value, false);
    }
    if value.starts_with("repeating-conic-gradient(") && value.ends_with(')') {
        return parse_conic_gradient(value, true);
    }

    None
}

/// Parse a linear-gradient CSS function.
pub(crate) fn parse_linear_gradient(value: &str, repeating: bool) -> Option<rustkit_css::Gradient> {
    // Strip prefix and suffix
    let prefix = if repeating {
        "repeating-linear-gradient("
    } else {
        "linear-gradient("
    };
    let inner = value.strip_prefix(prefix)?.strip_suffix(')')?.trim();

    // Split by commas, being careful about nested parentheses
    let parts = split_by_comma(inner);
    if parts.is_empty() {
        return None;
    }

    let mut direction = rustkit_css::GradientDirection::ToBottom; // default
    let mut stops_start = 0;

    // Check if first part is a direction
    let first = parts[0].trim();
    if first.starts_with("to ") {
        direction = parse_gradient_direction(first)?;
        stops_start = 1;
    } else if first.ends_with("deg") {
        // SAFETY: strip_suffix will succeed because we just checked ends_with("deg")
        if let Ok(deg) = first.strip_suffix("deg").unwrap().trim().parse::<f32>() {
            direction = rustkit_css::GradientDirection::Angle(deg);
            stops_start = 1;
        }
    }

    // Parse color stops
    let mut stops = Vec::new();
    for part in &parts[stops_start..] {
        stops.extend(parse_color_stops(part, false)?);
    }

    if stops.is_empty() {
        return None;
    }

    let gradient = if repeating {
        rustkit_css::LinearGradient::new_repeating(direction, stops)
    } else {
        rustkit_css::LinearGradient::new(direction, stops)
    };
    Some(rustkit_css::Gradient::Linear(gradient))
}

/// Parse a radial-gradient CSS function.
pub(crate) fn parse_radial_gradient(value: &str, repeating: bool) -> Option<rustkit_css::Gradient> {
    // Strip prefix and suffix
    let prefix = if repeating {
        "repeating-radial-gradient("
    } else {
        "radial-gradient("
    };
    let inner = value.strip_prefix(prefix)?.strip_suffix(')')?.trim();

    let parts = split_by_comma(inner);
    if parts.is_empty() {
        return None;
    }

    let mut shape = rustkit_css::RadialShape::Ellipse;
    let mut size = rustkit_css::RadialSize::FarthestCorner;
    let mut center = (0.5, 0.5);
    let mut stops_start = 0;

    let size_keyword = |t: &str| match t {
        "closest-side" => Some(rustkit_css::RadialSize::ClosestSide),
        "farthest-side" => Some(rustkit_css::RadialSize::FarthestSide),
        "closest-corner" => Some(rustkit_css::RadialSize::ClosestCorner),
        "farthest-corner" => Some(rustkit_css::RadialSize::FarthestCorner),
        _ => None,
    };
    let px_radius = |t: &str| t.strip_suffix("px").and_then(|v| v.parse::<f32>().ok());

    // Check for shape/size/position in first part
    let first = parts[0].trim().to_lowercase();
    let first_token = first.split_whitespace().next().unwrap_or("");
    if first.contains("circle")
        || first.contains("ellipse")
        || first.contains("at ")
        || size_keyword(first_token).is_some()
        || px_radius(first_token).is_some()
    {
        // css-images-3 §3.3.2 `[ <radial-shape> || <radial-size> ]`: the
        // size was never read — every radial gradient was farthest-corner,
        // so `closest-side at top` (a zero-height ellipse, solid last
        // colour in Chrome) painted a full cyan-to-blue ramp.
        let shape_and_size = if first.starts_with("at ") {
            ""
        } else {
            first.split(" at ").next().unwrap_or("")
        };
        let mut radii = Vec::new();
        let mut shape_given = false;
        for tok in shape_and_size.split_whitespace() {
            match tok {
                "circle" => {
                    shape = rustkit_css::RadialShape::Circle;
                    shape_given = true;
                }
                "ellipse" => shape_given = true,
                t => {
                    if let Some(s) = size_keyword(t) {
                        size = s;
                    } else if let Some(r) = px_radius(t) {
                        radii.push(r);
                    }
                }
            }
        }
        match radii[..] {
            // One length with no shape is a circle (§3.3.2).
            [r] => {
                if !shape_given {
                    shape = rustkit_css::RadialShape::Circle;
                }
                size = rustkit_css::RadialSize::Explicit(r, r);
            }
            [rx, ry] => size = rustkit_css::RadialSize::Explicit(rx, ry),
            _ => {}
        }
        // Parse "at" position
        if let Some(at_idx) = first.find(" at ") {
            let pos_str = &first[at_idx + 4..];
            let pos_parts: Vec<&str> = pos_str.split_whitespace().collect();
            if pos_parts.len() >= 2 {
                // CSS <position> keywords are order-INDEPENDENT: `top right`
                // == `right top` (left/right -> horizontal, top/bottom ->
                // vertical). Only length/percentage values are positional
                // (first = horizontal, second = vertical). Routing purely by
                // token order sent `at top right` to (0.0,1.0)=bottom-left.
                let (cx, cy) = resolve_position_pair(pos_parts[0], pos_parts[1]);
                center.0 = cx;
                center.1 = cy;
            } else if pos_parts.len() == 1 {
                // Single keyword: interpret as axis-specific position
                // "top"/"bottom" are vertical - horizontal stays centered
                // "left"/"right" are horizontal - vertical stays centered
                let keyword = pos_parts[0].trim().to_lowercase();
                match keyword.as_str() {
                    "top" => {
                        center.0 = 0.5;
                        center.1 = 0.0;
                    }
                    "bottom" => {
                        center.0 = 0.5;
                        center.1 = 1.0;
                    }
                    "left" => {
                        center.0 = 0.0;
                        center.1 = 0.5;
                    }
                    "right" => {
                        center.0 = 1.0;
                        center.1 = 0.5;
                    }
                    "center" => {
                        center.0 = 0.5;
                        center.1 = 0.5;
                    }
                    _ => {
                        // Percentage or other value - apply to both
                        let val = parse_position_value(pos_parts[0]);
                        center.0 = val;
                        center.1 = 0.5; // single value = x; y stays centred
                    }
                }
            }
        }
        stops_start = 1;
    }

    // Parse color stops
    let mut stops = Vec::new();
    for part in &parts[stops_start..] {
        stops.extend(parse_color_stops(part, false)?);
    }

    if stops.is_empty() {
        return None;
    }

    let gradient = if repeating {
        rustkit_css::RadialGradient::new_repeating(shape, size, center, stops)
    } else {
        rustkit_css::RadialGradient::new(shape, size, center, stops)
    };
    Some(rustkit_css::Gradient::Radial(gradient))
}

/// Parse a conic-gradient CSS function.
pub(crate) fn parse_conic_gradient(value: &str, repeating: bool) -> Option<rustkit_css::Gradient> {
    // Strip prefix and suffix
    let prefix = if repeating {
        "repeating-conic-gradient("
    } else {
        "conic-gradient("
    };
    let inner = value.strip_prefix(prefix)?.strip_suffix(')')?.trim();

    let parts = split_by_comma(inner);
    if parts.is_empty() {
        return None;
    }

    let mut from_angle = 0.0;
    let mut center = (0.5, 0.5);
    let mut stops_start = 0;

    // Check for "from" angle and "at" position in first part
    let first = parts[0].trim().to_lowercase();
    if first.starts_with("from ") || first.contains(" at ") {
        // Parse "from Xdeg"
        if let Some(rest) = first.strip_prefix("from ") {
            if let Some(deg_end) = rest.find("deg") {
                if let Ok(deg) = rest[..deg_end].trim().parse::<f32>() {
                    from_angle = deg;
                }
            }
        }

        // Parse "at X Y"
        if let Some(at_idx) = first.find(" at ") {
            let pos_str = &first[at_idx + 4..];
            let pos_parts: Vec<&str> = pos_str.split_whitespace().collect();
            if pos_parts.len() >= 2 {
                // Order-independent keyword <position> (see resolve_position_pair);
                // conic shared the same order-only bug as radial.
                let (cx, cy) = resolve_position_pair(pos_parts[0], pos_parts[1]);
                center.0 = cx;
                center.1 = cy;
            } else if pos_parts.len() == 1 {
                // Single keyword: interpret as axis-specific position
                let keyword = pos_parts[0].trim().to_lowercase();
                match keyword.as_str() {
                    "top" => {
                        center.0 = 0.5;
                        center.1 = 0.0;
                    }
                    "bottom" => {
                        center.0 = 0.5;
                        center.1 = 1.0;
                    }
                    "left" => {
                        center.0 = 0.0;
                        center.1 = 0.5;
                    }
                    "right" => {
                        center.0 = 1.0;
                        center.1 = 0.5;
                    }
                    "center" => {
                        center.0 = 0.5;
                        center.1 = 0.5;
                    }
                    _ => {
                        let val = parse_position_value(pos_parts[0]);
                        center.0 = val;
                        center.1 = 0.5; // single value = x; y stays centred
                    }
                }
            }
        }
        stops_start = 1;
    }

    // Parse color stops
    let mut stops = Vec::new();
    for part in &parts[stops_start..] {
        stops.extend(parse_color_stops(part, true)?);
    }

    if stops.is_empty() {
        return None;
    }

    let gradient = if repeating {
        rustkit_css::ConicGradient::new_repeating(from_angle, center, stops)
    } else {
        rustkit_css::ConicGradient::new(from_angle, center, stops)
    };
    Some(rustkit_css::Gradient::Conic(gradient))
}

/// Parse a gradient direction keyword.
pub(crate) fn parse_gradient_direction(value: &str) -> Option<rustkit_css::GradientDirection> {
    match value.trim().to_lowercase().as_str() {
        "to top" => Some(rustkit_css::GradientDirection::ToTop),
        "to bottom" => Some(rustkit_css::GradientDirection::ToBottom),
        "to left" => Some(rustkit_css::GradientDirection::ToLeft),
        "to right" => Some(rustkit_css::GradientDirection::ToRight),
        "to top left" | "to left top" => Some(rustkit_css::GradientDirection::ToTopLeft),
        "to top right" | "to right top" => Some(rustkit_css::GradientDirection::ToTopRight),
        "to bottom left" | "to left bottom" => Some(rustkit_css::GradientDirection::ToBottomLeft),
        "to bottom right" | "to right bottom" => {
            Some(rustkit_css::GradientDirection::ToBottomRight)
        }
        _ => None,
    }
}

/// The CSS type a math expression resolves to, as far as a gradient stop
/// cares (Values 4 §10; a `%` is its own type, as pinned Chrome 148 does not
/// mix it with an angle).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum MathTy {
    Num,
    Len,
    Ang,
    Pct,
}

pub(crate) const LENGTH_UNITS: [&str; 49] = [
    "px", "em", "rem", "ex", "rex", "cap", "rcap", "ch", "rch", "ic", "ric", "lh", "rlh", "vw", "vh", "vi", "vb",
    "vmin", "vmax", "svw", "svh", "svi", "svb", "svmin", "svmax", "lvw", "lvh", "lvi", "lvb", "lvmin", "lvmax",
    "dvw", "dvh", "dvi", "dvb", "dvmin", "dvmax", "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax", "cm", "mm", "q",
    "in", "pt", "pc",
];

pub(crate) fn is_length_unit(unit: &str) -> bool {
    LENGTH_UNITS.contains(&unit)
}

/// A number, with an exponent (`1e3`), and the text after it (its unit).
/// `token` is lowercase.
pub(crate) fn split_dimension(token: &str) -> Option<(f32, &str)> {
    let b = token.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let digits_from = i;
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
        i += 1;
    }
    if i == digits_from {
        return None;
    }
    if i < b.len() && b[i] == b'e' {
        let mut j = i + 1;
        if j < b.len() && matches!(b[j], b'+' | b'-') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    let n = token[..i].parse::<f32>().ok().filter(|n| n.is_finite())?;
    Some((n, &token[i..]))
}

/// The type of a gradient stop's math function (`calc(10px * sin(30deg))`),
/// or `None` when it is invalid or not supported by pinned Chrome 148
/// (`progress()` is not). The arguments of the functions that return a
/// different type than they take (sin, cos, tan, asin, acos, atan, atan2,
/// sign, pow, sqrt, log, exp) are skipped: only the result is typed.
/// `expr` is lowercase.
pub(crate) fn gradient_math_type(expr: &str, angular: bool) -> Option<MathTy> {
    struct P<'a> {
        b: &'a [u8],
        i: usize,
        angular: bool,
    }
    fn join(a: MathTy, b: MathTy, angular: bool) -> Option<MathTy> {
        use MathTy::*;
        match (a, b) {
            (Num, Num) => Some(Num),
            (Pct, Pct) => Some(Pct),
            (Len, Len) | (Len, Pct) | (Pct, Len) => (!angular).then_some(Len),
            (Ang, Ang) => Some(Ang),
            _ => None,
        }
    }
    impl P<'_> {
        fn ws(&mut self) {
            while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
        }
        fn eat(&mut self, c: u8) -> bool {
            self.ws();
            let hit = self.b.get(self.i) == Some(&c);
            self.i += usize::from(hit);
            hit
        }
        /// Skips a balanced `( ... )` whose `(` was just eaten.
        fn skip_args(&mut self) -> Option<()> {
            let mut depth = 1;
            while self.i < self.b.len() {
                match self.b[self.i] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                self.i += 1;
                if depth == 0 {
                    return Some(());
                }
            }
            None
        }
        fn sum(&mut self) -> Option<MathTy> {
            let mut ty = self.term()?;
            loop {
                self.ws();
                match self.b.get(self.i) {
                    Some(b'+') | Some(b'-') => {
                        self.i += 1;
                        let rhs = self.term()?;
                        ty = join(ty, rhs, self.angular)?;
                    }
                    _ => return Some(ty),
                }
            }
        }
        fn term(&mut self) -> Option<MathTy> {
            let mut ty = self.factor()?;
            loop {
                self.ws();
                match self.b.get(self.i) {
                    Some(b'*') => {
                        self.i += 1;
                        let rhs = self.factor()?;
                        ty = match (ty, rhs) {
                            (MathTy::Num, other) | (other, MathTy::Num) => other,
                            _ => return None,
                        };
                    }
                    Some(b'/') => {
                        self.i += 1;
                        (self.factor()? == MathTy::Num).then_some(())?;
                    }
                    _ => return Some(ty),
                }
            }
        }
        fn factor(&mut self) -> Option<MathTy> {
            self.ws();
            if self.eat(b'(') {
                let ty = self.sum()?;
                return self.eat(b')').then_some(ty);
            }
            let rest = std::str::from_utf8(&self.b[self.i..]).ok()?;
            if let Some((_, tail)) = split_dimension(rest) {
                let word = tail.bytes().take_while(|c| c.is_ascii_alphabetic()).count();
                let (unit, pct) = (&tail[..word], tail.starts_with('%'));
                let used = rest.len() - tail.len() + if pct { 1 } else { word };
                self.i += used;
                return match (unit, pct) {
                    ("", true) => Some(MathTy::Pct),
                    ("", false) => Some(MathTy::Num),
                    ("deg" | "grad" | "rad" | "turn", false) => Some(MathTy::Ang),
                    (u, false) if is_length_unit(u) => Some(MathTy::Len),
                    _ => None,
                };
            }
            let start = self.i;
            while self.i < self.b.len() && (self.b[self.i].is_ascii_alphanumeric() || matches!(self.b[self.i], b'-')) {
                self.i += 1;
            }
            let name = std::str::from_utf8(&self.b[start..self.i]).ok()?;
            if name.is_empty() {
                return None;
            }
            if !self.eat(b'(') {
                return matches!(name, "e" | "pi" | "infinity" | "-infinity" | "nan").then_some(MathTy::Num);
            }
            match name {
                "sin" | "cos" | "tan" | "sign" | "pow" | "sqrt" | "log" | "exp" => {
                    self.skip_args()?;
                    Some(MathTy::Num)
                }
                "asin" | "acos" | "atan" | "atan2" => {
                    self.skip_args()?;
                    Some(MathTy::Ang)
                }
                "sibling-index" | "sibling-count" => {
                    self.skip_args()?;
                    Some(MathTy::Num)
                }
                "calc" | "-webkit-calc" | "min" | "max" | "clamp" | "round" | "mod" | "rem" | "abs" | "hypot" => {
                    // A rounding strategy (`up`) leads `round()`'s arguments.
                    self.ws();
                    if name == "round" {
                        let at = self.i;
                        let word = self.b[at..].iter().take_while(|c| c.is_ascii_alphabetic() || **c == b'-').count();
                        if matches!(&self.b[at..at + word], b"nearest" | b"up" | b"down" | b"to-zero") {
                            self.i += word;
                            self.eat(b',');
                        }
                    }
                    let mut ty = self.sum()?;
                    while self.eat(b',') {
                        ty = join(ty, self.sum()?, self.angular)?;
                    }
                    self.eat(b')').then_some(ty)
                }
                _ => None,
            }
        }
    }
    let mut p = P { b: expr.as_bytes(), i: 0, angular };
    let ty = p.factor()?;
    p.ws();
    (p.i == p.b.len()).then_some(ty)
}

/// One `<color-stop>` list entry, as the stops it stands for. A color with
/// two positions (`#c4c4c400 70% 100%`) is CSS Images 4's shorthand for two
/// stops of that color (§3.4.3); until it was read, the whole entry was
/// dropped and a two-stop gradient painted as one flat color. `angular`
/// takes the positions of a conic gradient's `<angular-color-stop>` (`deg`,
/// `turn`, `rad`, `grad`) as fractions of a turn.
///
/// Positions are classified by CSS token type, case-insensitively: a
/// percentage, `0`, and the units read here are positions; any other
/// <dimension> of the right kind and a math function are valid CSS this
/// reader cannot resolve yet, so the stop keeps its colour with an automatic
/// position. Anything else (an ident, a bare non-zero number, another
/// function, a length where a conic gradient wants an angle or the reverse,
/// a third token) is invalid, and `None` invalidates the whole gradient, as
/// in Chrome 148. An entry whose first token is no colour yields no stops.
pub(crate) fn parse_color_stops(value: &str, angular: bool) -> Option<Vec<rustkit_css::ColorStop>> {
    use rustkit_css::StopPosition;
    enum Token {
        Read(StopPosition),
        Unread,
        Invalid,
    }
    let classify = |token: &str| -> Token {
        let token = token.to_ascii_lowercase();
        let num = |text: &str| text.parse::<f32>().ok().filter(|n| n.is_finite());
        if let Some(p) = token.strip_suffix('%').and_then(num) {
            return Token::Read(StopPosition::Percent(p / 100.0));
        }
        if token.contains('(') {
            let want = if angular { MathTy::Ang } else { MathTy::Len };
            return match gradient_math_type(&token, angular) {
                Some(ty) if ty == want || ty == MathTy::Pct => Token::Unread,
                _ => Token::Invalid,
            };
        }
        if let Some(n) = num(&token) {
            return if n == 0.0 { Token::Read(StopPosition::Percent(0.0)) } else { Token::Invalid };
        }
        let Some((n, unit)) = split_dimension(&token).filter(|(_, u)| !u.is_empty()) else {
            return Token::Invalid;
        };
        match (angular, unit) {
            (true, "deg") => Token::Read(StopPosition::Percent(n / 360.0)),
            (true, "grad") => Token::Read(StopPosition::Percent(n / 400.0)),
            (true, "rad") => Token::Read(StopPosition::Percent(n / std::f32::consts::TAU)),
            (true, "turn") => Token::Read(StopPosition::Percent(n)),
            (true, _) | (false, "deg" | "grad" | "rad" | "turn") => Token::Invalid,
            (false, "px") => Token::Read(StopPosition::Pixels(n)),
            (false, u) if is_length_unit(u) => Token::Unread,
            (false, _) => Token::Invalid,
        }
    };
    // Top-level tokens: a color like `rgb(0 0 0 / 50%)` holds its own spaces.
    let value = value.trim();
    let mut depth = 0;
    let mut tokens = Vec::new();
    let mut start = None;
    for (i, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        match (ch.is_whitespace() && depth == 0, start) {
            (false, None) => start = Some(i),
            (true, Some(st)) => {
                tokens.push(&value[st..i]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(st) = start {
        tokens.push(&value[st..]);
    }
    let Some(color) = tokens.first().and_then(|t| parse_color(t)) else {
        return Some(Vec::new());
    };
    let mut positions = Vec::new();
    for token in &tokens[1..] {
        match classify(token) {
            Token::Read(p) => positions.push(Some(p)),
            Token::Unread => positions.push(None),
            Token::Invalid => return None,
        }
    }
    match positions.len() {
        0 => Some(vec![rustkit_css::ColorStop { color, position: None }]),
        1 | 2 => Some(positions.into_iter().map(|position| rustkit_css::ColorStop { color, position }).collect()),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn parse_color_stop(value: &str) -> Option<rustkit_css::ColorStop> {
    let value = value.trim();

    // Try to find where the color ends and position begins
    // This is tricky because colors can be rgb(), rgba(), etc.
    let mut paren_depth = 0;
    let mut last_space = None;

    for (i, ch) in value.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth -= 1,
            ' ' if paren_depth == 0 => last_space = Some(i),
            _ => {}
        }
    }

    if let Some(space_idx) = last_space {
        let color_str = &value[..space_idx];
        let pos_str = &value[space_idx + 1..];
        let color = parse_color(color_str)?;

        if pos_str.ends_with('%') {
            // Percentage position (normalized to 0-1)
            let percent = pos_str
                .strip_suffix('%')
                .and_then(|s| s.parse::<f32>().ok())?;
            Some(rustkit_css::ColorStop::with_percent(color, percent / 100.0))
        } else if pos_str.ends_with("px") {
            // Pixel position - store as pixels for conversion at render time
            let pixels = pos_str
                .strip_suffix("px")
                .and_then(|s| s.parse::<f32>().ok())?;
            Some(rustkit_css::ColorStop::with_pixels(color, pixels))
        } else {
            // No recognized unit, try parsing as a number (treat as percentage)
            if let Ok(val) = pos_str.parse::<f32>() {
                Some(rustkit_css::ColorStop::with_percent(color, val / 100.0))
            } else {
                // No valid position, just the color
                Some(rustkit_css::ColorStop {
                    color,
                    position: None,
                })
            }
        }
    } else {
        // No position, just the color
        let color = parse_color(value)?;
        Some(rustkit_css::ColorStop {
            color,
            position: None,
        })
    }
}

/// Split a string by commas, respecting parentheses.
pub(crate) fn split_by_comma(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut paren_depth = 0;

    for (i, ch) in value.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth -= 1,
            ',' if paren_depth == 0 => {
                parts.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }

    if start < value.len() {
        parts.push(&value[start..]);
    }

    parts
}

/// Whether a selector (list) has an item that selects the root element
/// unconditionally: `:root` or `html`.
pub(crate) fn selects_the_root(selector: &str) -> bool {
    split_by_comma(selector).into_iter().any(|item| {
        let item = item.trim();
        item == ":root" || item.eq_ignore_ascii_case("html")
    })
}

// ==================== Background Layer Parsing ====================

/// Parse `object-position` (CSS Images 3 §5.6; the `<position>` grammar
/// background-position uses) into a fraction of the free space per axis
/// and a pixel offset per axis: `right 10px top` is (1, 0) and (-10, 0).
pub(crate) fn parse_object_position(value: &str) -> ((f32, f32), (f32, f32)) {
    use rustkit_css::BackgroundPositionValue::{Calc, Percent, Px};
    let split = |v| match v {
        Percent(p) => (p, 0.0),
        Px(px) => (0.0, px),
        Calc { percent, px } => (percent, px),
    };
    let position = parse_background_position(value);
    let (fx, ox) = split(position.x);
    let (fy, oy) = split(position.y);
    ((fx, fy), (ox, oy))
}

/// Parse a single background layer from CSS (may contain image, position, size, repeat).
pub(crate) fn parse_background_layer(value: &str) -> Option<rustkit_css::BackgroundLayer> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    let mut layer = rustkit_css::BackgroundLayer::default();

    // Check for gradient
    if let Some(gradient) = parse_gradient(value) {
        layer.image = rustkit_css::BackgroundImage::Gradient(gradient);
        return Some(layer);
    }

    // Check for url(). `parse_css_url` is case-insensitive (`URL(...)`),
    // keeps a `)` or `;` inside a quoted url, and rejects a bad url
    // (`url(it's)`, `url(a(b.png)`) the way Chromium does (#972 R1).
    if value.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("url(")) {
        let url = rustkit_css::mask::parse_css_url(value)?;
        layer.image = rustkit_css::BackgroundImage::Url(url);
        return Some(layer);
    }

    // Check if it's a color (these don't create image layers)
    if parse_color(value).is_some() {
        return None;
    }

    // Check for keywords like "none"
    if value == "none" {
        return None;
    }

    None
}

/// One comma-separated layer of the `background` shorthand
/// (css-backgrounds-3 §3.10): an image, a position with an optional
/// `/ size`, a repeat style, an attachment and up to two boxes, in any
/// order, and a colour beside them. Returns the colour the layer names and
/// the layer, with no image too: its size, position, repeat and origin are
/// the longhands the shorthand sets (`BackgroundLonghands::note_shorthand`,
/// #1813 R2).
///
/// `None` when a token is none of these: the declaration is invalid and
/// must be dropped whole, not applied as a reset. An image function Chrome
/// paints but RustKit does not yet (`image-set()`, `cross-fade()`) is
/// skipped rather than failing it.
pub(crate) fn shorthand_layer_parts(
    value: &str,
) -> Option<(Option<rustkit_css::Color>, rustkit_css::BackgroundLayer)> {
    // `center/cover` is one whitespace token: give the slash its own.
    let mut spaced = String::with_capacity(value.len() + 2);
    let mut depth = 0usize;
    for ch in value.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if ch == '/' && depth == 0 {
            spaced.push_str(" / ");
        } else {
            spaced.push(ch);
        }
    }

    let numeric = |lower: &str| {
        let digits = lower.strip_prefix(['-', '+']).unwrap_or(lower);
        digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
    };
    // A math function: a position or size value, resolved or not.
    let math = |lower: &str| {
        ["calc(", "min(", "max(", "clamp("]
            .iter()
            .any(|f| lower.starts_with(f))
    };

    let mut layer = rustkit_css::BackgroundLayer::default();
    let mut color = None;
    let mut position: Vec<&str> = Vec::new();
    let mut size: Vec<&str> = Vec::new();
    let mut repeats: Vec<rustkit_css::BackgroundRepeat> = Vec::new();
    let mut boxes = 0;
    let mut in_size = false;

    for token in split_top_level_whitespace(&spaced) {
        let lower = token.to_ascii_lowercase();
        if token == "/" {
            in_size = true;
            continue;
        }
        if in_size {
            let takes = match size.len() {
                0 => matches!(lower.as_str(), "auto" | "cover" | "contain") || numeric(&lower),
                1 => {
                    !matches!(size[0], "cover" | "contain")
                        && (lower == "auto" || numeric(&lower))
                }
                _ => false,
            };
            if takes {
                size.push(token);
                continue;
            }
            // A `calc()` (or `min()`/`max()`/`clamp()`) size is not
            // resolved yet: it holds its place as `auto` rather than being
            // read as a position.
            if math(&lower) && size.len() < 2 {
                size.push("auto");
                continue;
            }
            in_size = false;
        }
        match lower.as_str() {
            "none" | "scroll" | "fixed" | "local" => {}
            "repeat" | "repeat-x" | "repeat-y" | "no-repeat" | "space" | "round" => {
                repeats.push(parse_background_repeat(&lower));
            }
            "border-box" | "padding-box" | "content-box" => {
                // One box sets both origin and clip; a second is the clip.
                if boxes == 0 {
                    layer.origin = parse_background_origin(&lower);
                }
                layer.clip = match lower.as_str() {
                    "padding-box" => rustkit_css::BackgroundClip::PaddingBox,
                    "content-box" => rustkit_css::BackgroundClip::ContentBox,
                    _ => rustkit_css::BackgroundClip::BorderBox,
                };
                boxes += 1;
            }
            // backgrounds-4 `text` is a clip box only; it never sets the
            // origin.
            "text" => {
                layer.clip = rustkit_css::BackgroundClip::Text;
                boxes += 1;
            }
            "left" | "right" | "top" | "bottom" | "center" => position.push(token),
            _ if lower.starts_with("url(") && token.ends_with(')') => {
                layer.image = rustkit_css::BackgroundImage::Url(rustkit_css::mask::parse_css_url(token)?);
            }
            _ if numeric(&lower) || math(&lower) => position.push(token),
            _ => {
                if let Some(gradient) = parse_gradient(token) {
                    layer.image = rustkit_css::BackgroundImage::Gradient(gradient);
                } else if let Some(c) = parse_color(token) {
                    color = Some(c);
                } else if is_unresolved_color(token) {
                    // A valid colour RustKit cannot resolve yet: the rest
                    // of the layer (its image above all) still applies.
                } else {
                    const UNPAINTED: [&str; 10] = [
                        "image-set(",
                        "-webkit-image-set(",
                        "cross-fade(",
                        "-webkit-cross-fade(",
                        "-webkit-gradient(",
                        "element(",
                        "paint(",
                        "var(",
                        "env(",
                        "attr(",
                    ];
                    if !UNPAINTED.iter().any(|f| lower.starts_with(f)) {
                        return None;
                    }
                }
            }
        }
    }

    if !position.is_empty() {
        layer.position = parse_background_position(&position.join(" "));
    }
    if !size.is_empty() {
        layer.size = parse_background_size(&size.join(" "));
    }
    {
        use rustkit_css::BackgroundRepeat::{NoRepeat, Repeat, RepeatX, RepeatY};
        layer.repeat = match repeats.as_slice() {
            [] => layer.repeat,
            // Two values are the horizontal then the vertical style.
            [Repeat, NoRepeat] => RepeatX,
            [NoRepeat, Repeat] => RepeatY,
            [first, ..] => *first,
        };
    }

    Some((color, layer))
}

/// Parse a position value (percentage, keyword, or length).
pub(crate) fn parse_position_value(value: &str) -> f32 {
    let value = value.trim().to_lowercase();
    match value.as_str() {
        "left" | "top" => 0.0,
        "center" => 0.5,
        "right" | "bottom" => 1.0,
        _ if value.ends_with('%') => value
            .strip_suffix('%')
            .and_then(|s| s.parse::<f32>().ok())
            .map(|p| p / 100.0)
            .unwrap_or(0.5),
        _ => 0.5,
    }
}

/// Resolve a two-value CSS `<position>` (as used in `gradient(... at A B ...)`)
/// into `(x, y)` fractions of the box.
///
/// Per CSS Values §<position>, when both values are KEYWORDS the order does
/// not matter: `top right` and `right top` both mean x=right, y=top, because
/// left/right always name the horizontal axis and top/bottom the vertical.
/// Only length/percentage values are positional (first = horizontal, second =
/// vertical). `center` is axis-neutral and takes whichever axis is left.
///
/// The previous code assigned `a -> x, b -> y` unconditionally, so `at top
/// right` resolved to (0.0, 1.0) = bottom-left. Symmetric positions
/// (`top left`, `bottom right`, `center`) are swap-invariant, which is why the
/// bug only surfaced on asymmetric keyword pairs like `top right`.
pub(crate) fn resolve_position_pair(a: &str, b: &str) -> (f32, f32) {
    let ka = a.trim().to_lowercase();
    let kb = b.trim().to_lowercase();
    let is_horiz = |k: &str| matches!(k, "left" | "right");
    let is_vert = |k: &str| matches!(k, "top" | "bottom");

    if is_vert(&ka) || is_horiz(&kb) {
        // First value names the vertical axis (or second names horizontal),
        // e.g. `top right` / `center left` -> swap so x gets the horizontal.
        (parse_position_value(&kb), parse_position_value(&ka))
    } else {
        // Natural order: `left top`, `right center`, or numeric `50% 25%`.
        (parse_position_value(&ka), parse_position_value(&kb))
    }
}
