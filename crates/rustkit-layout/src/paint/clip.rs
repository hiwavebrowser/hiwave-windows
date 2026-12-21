use super::{BorderRadius, CornerRadius, DisplayCommand, DisplayList};
use crate::{path_data, BoxType, LayoutBox, Position, Rect};
use rustkit_css::{Color, Length};

/// What of `command` is inside `clip` (both in document space), appended
/// to `out`.
///
/// The renderer clips quads against its clip stack, not polygons, circles
/// or strokes, so the `PushClip` around a vector background held nothing
/// in: a box showing one icon of a sprite sheet painted the whole sheet,
/// and carried every command of it into every frame (wikipedia.org's
/// portal: 21 boxes, 1.67 million commands). A command wholly inside is
/// kept as it is and one wholly outside is dropped. One across the edge
/// becomes the polygons the renderer would draw for it (a quad per stroke
/// segment, 48 sides to a circle), each cut at the edge.
pub fn clip_vector_command(
    command: DisplayCommand,
    clip: Rect,
    out: &mut Vec<DisplayCommand>,
) {
    use DisplayCommand as C;
    const SIDES: usize = 48;

    let (left, top, right, bottom) = (clip.x, clip.y, clip.x + clip.width, clip.y + clip.height);
    let misses = |b: (f32, f32, f32, f32)| b.2 <= left || b.0 >= right || b.3 <= top || b.1 >= bottom;
    let within = |b: (f32, f32, f32, f32)| b.0 >= left && b.2 <= right && b.1 >= top && b.3 <= bottom;
    let bounds = |points: &[(f32, f32)], half: f32| {
        points.iter().fold(
            (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
            |(x0, y0, x1, y1), &(x, y)| (x0.min(x - half), y0.min(y - half), x1.max(x + half), y1.max(y + half)),
        )
    };
    let around = |cx: f32, cy: f32, rx: f32, ry: f32| -> Vec<(f32, f32)> {
        (0..SIDES)
            .map(|i| {
                let angle = i as f32 / SIDES as f32 * std::f32::consts::TAU;
                (cx + rx * angle.cos(), cy + ry * angle.sin())
            })
            .collect()
    };
    // A filled polygon, cut.
    let fill = |points: Vec<(f32, f32)>, color, out: &mut Vec<C>| {
        let b = bounds(&points, 0.0);
        if points.is_empty() || misses(b) {
            return;
        }
        let points = if within(b) { points } else { clip_polygon(points, clip) };
        if points.len() >= 3 {
            out.push(C::FillPolygon { points, color });
        }
    };
    // The segments of a stroke, each as the quad the renderer draws for it.
    let stroke = |points: &[(f32, f32)], color, width: f32, out: &mut Vec<C>| {
        for pair in points.windows(2) {
            let ((x1, y1), (x2, y2)) = (pair[0], pair[1]);
            let (dx, dy) = (x2 - x1, y2 - y1);
            let length = (dx * dx + dy * dy).sqrt();
            if length > 0.0 {
                let (nx, ny) = (-dy / length * width * 0.5, dx / length * width * 0.5);
                let quad = vec![(x1 + nx, y1 + ny), (x2 + nx, y2 + ny), (x2 - nx, y2 - ny), (x1 - nx, y1 - ny)];
                fill(quad, color, out);
            }
        }
    };
    // Whole, gone, or neither.
    let place = |b: (f32, f32, f32, f32)| if misses(b) { None } else { Some(within(b)) };

    match command {
        C::FillPolygon { points, color } => fill(points, color, out),
        C::FillQuads { quads, color } => {
            for quad in quads.iter() {
                fill(quad.to_vec(), color, out);
            }
        }
        C::GradientPolygon { points, colors } => {
            let b = bounds(&points, 0.0);
            if points.len() < 3 || points.len() != colors.len() || misses(b) {
                return;
            }
            let (points, colors) = if within(b) { (points, colors) } else { clip_gradient_polygon(points, colors, clip) };
            if points.len() >= 3 {
                out.push(C::GradientPolygon { points, colors });
            }
        }
        C::FillRect { rect, color } => {
            let (x0, y0) = (rect.x.max(left), rect.y.max(top));
            let (x1, y1) = ((rect.x + rect.width).min(right), (rect.y + rect.height).min(bottom));
            if x1 > x0 && y1 > y0 {
                out.push(C::FillRect {
                    rect: Rect::new(x0, y0, x1 - x0, y1 - y0),
                    color,
                });
            }
        }
        C::FillCircle { cx, cy, radius, color } => {
            match place((cx - radius, cy - radius, cx + radius, cy + radius)) {
                Some(true) => out.push(command),
                Some(false) => fill(around(cx, cy, radius, radius), color, out),
                None => {}
            }
        }
        C::FillEllipse { rect, color } => {
            match place((rect.x, rect.y, rect.x + rect.width, rect.y + rect.height)) {
                Some(true) => out.push(command),
                Some(false) => {
                    let (rx, ry) = (rect.width * 0.5, rect.height * 0.5);
                    fill(around(rect.x + rx, rect.y + ry, rx, ry), color, out);
                }
                None => {}
            }
        }
        C::StrokeCircle { cx, cy, radius, color, width } => {
            let outer = radius + width * 0.5;
            match place((cx - outer, cy - outer, cx + outer, cy + outer)) {
                Some(true) => out.push(command),
                Some(false) => {
                    // The annulus r ± w/2, a quad per side.
                    let inner = (radius - width * 0.5).max(0.0);
                    let (ring_out, ring_in) = (around(cx, cy, outer, outer), around(cx, cy, inner, inner));
                    for i in 0..SIDES {
                        let j = (i + 1) % SIDES;
                        fill(vec![ring_out[i], ring_out[j], ring_in[j], ring_in[i]], color, out);
                    }
                }
                None => {}
            }
        }
        C::Line { x1, y1, x2, y2, color, width } => match place(bounds(&[(x1, y1), (x2, y2)], width * 0.5)) {
            Some(true) => out.push(command),
            Some(false) => stroke(&[(x1, y1), (x2, y2)], color, width, out),
            None => {}
        },
        C::Polyline { ref points, color, width } => match place(bounds(points, width * 0.5)) {
            Some(true) => out.push(command),
            Some(false) => stroke(points, color, width, out),
            None => {}
        },
        C::StrokePolygon { ref points, color, width } => match place(bounds(points, width * 0.5)) {
            Some(true) => out.push(command),
            Some(false) => {
                let mut closed = points.clone();
                closed.extend(points.first().copied());
                stroke(&closed, color, width, out);
            }
            None => {}
        },
        // Kept whole when any of it may be inside.
        C::StrokeRect { rect, width, .. } => {
            let half = width * 0.5;
            if !misses((rect.x - half, rect.y - half, rect.x + rect.width + half, rect.y + rect.height + half)) {
                out.push(command);
            }
        }
        other => out.push(other),
    }
}

fn clip_polygon_with<V: Copy>(
    points: Vec<V>,
    clip: Rect,
    point: impl Fn(V) -> (f32, f32),
    interp: impl Fn(V, V, f32, (f32, f32)) -> V,
) -> Vec<V> {
    let edges = [
        (true, clip.x, true),
        (true, clip.x + clip.width, false),
        (false, clip.y, true),
        (false, clip.y + clip.height, false),
    ];
    let mut output = points;
    for (vertical, bound, keep_from) in edges {
        let input = std::mem::take(&mut output);
        let Some(&last) = input.last() else {
            break;
        };
        let along = |p: (f32, f32)| if vertical { p.0 } else { p.1 };
        let inside = |p: (f32, f32)| if keep_from { along(p) >= bound } else { along(p) <= bound };
        let mut previous = last;
        for &current in &input {
            let (cp, pp) = (point(current), point(previous));
            if inside(cp) != inside(pp) {
                let t = (bound - along(pp)) / (along(cp) - along(pp));
                let x = pp.0 + (cp.0 - pp.0) * t;
                let y = pp.1 + (cp.1 - pp.1) * t;
                let edge_pt = if vertical { (bound, y) } else { (x, bound) };
                output.push(interp(previous, current, t, edge_pt));
            }
            if inside(cp) {
                output.push(current);
            }
            previous = current;
        }
    }
    output
}

/// The part of the polygon `points` inside `clip` (Sutherland-Hodgman, one
/// pass per edge of the rectangle). A convex polygon stays convex.
pub fn clip_polygon(points: Vec<(f32, f32)>, clip: Rect) -> Vec<(f32, f32)> {
    clip_polygon_with(points, clip, |p| p, |_, _, _, edge_pt| edge_pt)
}

/// The part of the convex polygon `points` inside `clip`, as
/// [`clip_polygon`] cuts it, with a colour carried on each point.
pub fn clip_gradient_polygon(
    points: Vec<(f32, f32)>,
    colors: Vec<Color>,
    clip: Rect,
) -> (Vec<(f32, f32)>, Vec<Color>) {
    // `clip_polygon` with a colour carried on each point: a point made on a
    // clip edge takes the colour that far along its side, which is the
    // polygon's own (its colour is linear across it).
    let lerp = |a: Color, b: Color, t: f32| {
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
        Color::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), a.a + (b.a - a.a) * t)
    };
    let zipped: Vec<((f32, f32), Color)> = points.into_iter().zip(colors).collect();
    clip_polygon_with(
        zipped,
        clip,
        |v| v.0,
        |prev, curr, t, edge_pt| (edge_pt, lerp(prev.1, curr.1, t)),
    )
    .into_iter()
    .unzip()
}

/// Parse a CSS length value to pixels
pub(crate) fn parse_length(value: &str) -> Option<f32> {
    // Delegates to rustkit-css (duplication audit P0: this was a third,
    // px-only parse_length). Only px-resolvable values map to f32 here —
    // percent/em stay None exactly as before, but units and unitless zero
    // now parse consistently with the rest of the engine.
    match rustkit_css::parse_length(value)? {
        rustkit_css::Length::Px(v) => Some(v),
        rustkit_css::Length::Zero => Some(0.0),
        _ => None,
    }
}

/// How far a `clip-path: path()` / `shape()` curve may stray from the true
/// one when flattened, in CSS px (as `rustkit-svg` flattens `<path>`).
const CLIP_FLATTEN_TOLERANCE_PX: f32 = 0.1;

/// What a `clip-path` clips a box to, in document space.
#[derive(Debug, Clone)]
pub(crate) enum ShapeClip {
    /// A rectangle, its corners rounded when the radius is not zero.
    Rounded(Rect, BorderRadius),
    /// Closed polygons (`polygon()`, flattened `path()` / `shape()`) and
    /// their fill rule; `bounds` is their bounding box.
    Path {
        bounds: Rect,
        contours: Vec<Vec<(f32, f32)>>,
        even_odd: bool,
    },
}

impl ShapeClip {
    /// An outline clip; contours with no area (a valid `path('M 0 0 L 100
    /// 100')` or `path('M 10 10')`) clip everything, as in Chrome 148. An
    /// unparsable path never gets here: it is no clip (`path_data::is_valid`).
    fn outline(contours: Vec<Vec<(f32, f32)>>, even_odd: bool) -> ShapeClip {
        let contours: Vec<Vec<(f32, f32)>> = contours.into_iter().filter(|c| c.len() >= 3).collect();
        let (mut x0, mut y0) = (f32::INFINITY, f32::INFINITY);
        let (mut x1, mut y1) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &(x, y) in contours.iter().flatten() {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        if !(x0 < x1 && y0 < y1) {
            return ShapeClip::Rounded(Rect::new(0.0, 0.0, 0.0, 0.0), BorderRadius::default());
        }
        let bounds = Rect::new(x0, y0, x1 - x0, y1 - y0);
        // A single axis-aligned rectangle is a plain rect clip.
        if let [only] = contours.as_slice() {
            let mut ring: Vec<(f32, f32)> = only.clone();
            if ring.len() == 5 && ring[0] == ring[4] {
                ring.pop();
            }
            let axis_aligned = ring.len() == 4
                && (0..4).all(|i| {
                    let (a, b) = (ring[i], ring[(i + 1) % 4]);
                    a.0 == b.0 || a.1 == b.1
                })
                && ring.iter().all(|&(x, y)| (x == x0 || x == x1) && (y == y0 || y == y1));
            if axis_aligned {
                return ShapeClip::Rounded(bounds, BorderRadius::default());
            }
        }
        ShapeClip::Path { bounds, contours, even_odd }
    }

    /// Whether the clip keeps the point (a hit test inside it).
    pub(crate) fn contains(&self, x: f32, y: f32) -> bool {
        match self {
            ShapeClip::Rounded(rect, radius) => rounded_rect_contains(*rect, radius, x, y),
            ShapeClip::Path { bounds, contours, even_odd } => {
                bounds.contains(x, y) && path_contains(contours, *even_odd, x, y)
            }
        }
    }
}

/// Whether `(x, y)` is inside `rect` with its corners rounded by `radius`.
fn rounded_rect_contains(rect: Rect, radius: &BorderRadius, x: f32, y: f32) -> bool {
    if !(x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height) {
        return false;
    }
    let (r, b) = (rect.x + rect.width, rect.y + rect.height);
    let corners = [
        (radius.top_left, rect.x + radius.top_left.h, rect.y + radius.top_left.v),
        (radius.top_right, r - radius.top_right.h, rect.y + radius.top_right.v),
        (radius.bottom_right, r - radius.bottom_right.h, b - radius.bottom_right.v),
        (radius.bottom_left, rect.x + radius.bottom_left.h, b - radius.bottom_left.v),
    ];
    for (i, (c, cx, cy)) in corners.into_iter().enumerate() {
        if c.h <= 0.0 || c.v <= 0.0 {
            continue;
        }
        let in_corner = match i {
            0 => x < cx && y < cy,
            1 => x > cx && y < cy,
            2 => x > cx && y > cy,
            _ => x < cx && y > cy,
        };
        if in_corner {
            let (dx, dy) = ((x - cx) / c.h, (y - cy) / c.v);
            return dx * dx + dy * dy <= 1.0;
        }
    }
    true
}

/// Whether `(x, y)` is inside the closed `contours` by the nonzero rule, or
/// the even-odd rule when `even_odd`.
pub fn path_contains(contours: &[Vec<(f32, f32)>], even_odd: bool, x: f32, y: f32) -> bool {
    let mut winding = 0i32;
    let mut crossings = 0u32;
    for contour in contours {
        let n = contour.len();
        for i in 0..n {
            let (a, b) = (contour[i], contour[(i + 1) % n]);
            if (a.1 <= y) != (b.1 <= y) {
                let t = (y - a.1) / (b.1 - a.1);
                if a.0 + t * (b.0 - a.0) > x {
                    crossings += 1;
                    winding += if b.1 > a.1 { 1 } else { -1 };
                }
            }
        }
    }
    if even_odd {
        crossings % 2 == 1
    } else {
        winding != 0
    }
}

/// A basic shape's optional leading `<fill-rule>,`: whether it is
/// `evenodd`, and the rest.
fn fill_rule_prefix(args: &str) -> (bool, &str) {
    for (keyword, even_odd) in [("nonzero", false), ("evenodd", true)] {
        if args.get(..7).is_some_and(|head| head.eq_ignore_ascii_case(keyword)) {
            let rest = args[7..].trim_start();
            return (even_odd, rest.strip_prefix(',').unwrap_or(rest).trim());
        }
    }
    (false, args)
}

/// `shape()` (css-shapes-1 §3.1.3) commands after the optional fill rule,
/// lowercased, as SVG path commands in px from the reference box's corner.
/// `px` resolves a length or percentage against a basis; `w`/`h` are the
/// reference box's size. `None` when any command does not read.
pub(super) fn shape_commands(
    list: &str,
    px: &dyn Fn(&str, f32) -> Option<f32>,
    w: f32,
    h: f32,
) -> Option<Vec<path_data::PathCommand>> {
    use crate::path_data::PathCommand as P;
    let x_of = |t: &str| match t {
        "left" => Some(0.0),
        "center" => Some(w / 2.0),
        "right" => Some(w),
        t => px(t, w),
    };
    let y_of = |t: &str| match t {
        "top" => Some(0.0),
        "center" => Some(h / 2.0),
        "bottom" => Some(h),
        t => px(t, h),
    };
    let pair = |t: &[&str]| -> Option<(f32, f32)> {
        match t {
            [x, y] => Some((x_of(x)?, y_of(y)?)),
            _ => None,
        }
    };
    let mut items = list.split(',').map(str::trim);
    let from: Vec<&str> = items.next()?.split_whitespace().collect();
    let (x, y) = match from.as_slice() {
        ["from", rest @ ..] => pair(rest)?,
        _ => return None,
    };
    let mut out = vec![P::MoveTo(x, y)];
    for item in items {
        let t: Vec<&str> = item.split_whitespace().collect();
        let by = t.get(1) == Some(&"by");
        if t.len() > 1 && !by && t[1] != "to" {
            return None;
        }
        let cmd = match t.as_slice() {
            ["close"] => P::Close,
            ["move", _, x, y] => {
                let (x, y) = pair(&[x, y])?;
                if by { P::MoveToRel(x, y) } else { P::MoveTo(x, y) }
            }
            ["line", _, x, y] => {
                let (x, y) = pair(&[x, y])?;
                if by { P::LineToRel(x, y) } else { P::LineTo(x, y) }
            }
            ["hline", _, x] => {
                let x = x_of(x)?;
                if by { P::HorizontalToRel(x) } else { P::HorizontalTo(x) }
            }
            ["vline", _, y] => {
                let y = y_of(y)?;
                if by { P::VerticalToRel(y) } else { P::VerticalTo(y) }
            }
            ["curve", _, x, y, "with", c @ ..] => {
                let (x, y) = pair(&[x, y])?;
                match c {
                    [c1x, c1y] => {
                        let (a, b) = pair(&[c1x, c1y])?;
                        if by { P::QuadToRel(a, b, x, y) } else { P::QuadTo(a, b, x, y) }
                    }
                    [c1x, c1y, "/", c2x, c2y] => {
                        let (a, b) = pair(&[c1x, c1y])?;
                        let (c, d) = pair(&[c2x, c2y])?;
                        if by { P::CubicToRel(a, b, c, d, x, y) } else { P::CubicTo(a, b, c, d, x, y) }
                    }
                    _ => return None,
                }
            }
            ["smooth", _, x, y] => {
                let (x, y) = pair(&[x, y])?;
                if by { P::SmoothQuadToRel(x, y) } else { P::SmoothQuadTo(x, y) }
            }
            ["smooth", _, x, y, "with", c2x, c2y] => {
                let (x, y) = pair(&[x, y])?;
                let (c, d) = pair(&[c2x, c2y])?;
                if by { P::SmoothCubicToRel(c, d, x, y) } else { P::SmoothCubicTo(c, d, x, y) }
            }
            ["arc", _, x, y, "of", rest @ ..] => {
                let (x, y) = pair(&[x, y])?;
                let mut radii = Vec::new();
                let mut i = 0;
                while i < rest.len() && radii.len() < 2 {
                    if matches!(rest[i], "cw" | "ccw" | "large" | "small" | "rotate") {
                        break;
                    }
                    radii.push(rest[i]);
                    i += 1;
                }
                let (rx, ry) = match radii.as_slice() {
                    [r] => (px(r, w)?, px(r, h)?),
                    [a, b] => (px(a, w)?, px(b, h)?),
                    _ => return None,
                };
                let (mut sweep, mut large, mut angle) = (false, false, 0.0);
                while i < rest.len() {
                    match rest[i] {
                        "cw" => sweep = true,
                        "ccw" => sweep = false,
                        "large" => large = true,
                        "small" => large = false,
                        "rotate" => {
                            i += 1;
                            let a = rest.get(i)?;
                            angle = if let Some(v) = a.strip_suffix("deg") {
                                v.parse().ok()?
                            } else if let Some(v) = a.strip_suffix("grad") {
                                v.parse::<f32>().ok()? * 0.9
                            } else if let Some(v) = a.strip_suffix("rad") {
                                v.parse::<f32>().ok()?.to_degrees()
                            } else if let Some(v) = a.strip_suffix("turn") {
                                v.parse::<f32>().ok()? * 360.0
                            } else if *a == "0" {
                                0.0
                            } else {
                                return None;
                            };
                        }
                        _ => return None,
                    }
                    i += 1;
                }
                if by {
                    P::ArcToRel(rx, ry, angle, large, sweep, x, y)
                } else {
                    P::ArcTo(rx, ry, angle, large, sweep, x, y)
                }
            }
            _ => return None,
        };
        out.push(cmd);
    }
    Some(out)
}

impl DisplayList {
    /// The box's border-box corner radii as used: resolved to pixels per
    /// axis and reduced so adjacent corners do not overlap.
    ///
    /// The background, the border and the overflow clip all start from this
    /// one value, so they round in the same place; if they resolved radii
    /// separately the clip could cut into the paint it is meant to contain.
    pub(super) fn border_radius_px(&self, layout_box: &LayoutBox) -> BorderRadius {
        let s = &layout_box.style;
        let border_rect = layout_box.dimensions.border_box();
        let font_size = match s.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let root_font_size = self.root_font_size;
        // A percentage is of the border box's width for the horizontal
        // radius and of its height for the vertical one (§5.1).
        let corner = |c: &rustkit_css::CornerRadius| CornerRadius {
            h: c.horizontal
                .to_px(font_size, root_font_size, border_rect.width),
            v: c.vertical
                .to_px(font_size, root_font_size, border_rect.height),
        };
        BorderRadius {
            top_left: corner(&s.border_top_left_radius),
            top_right: corner(&s.border_top_right_radius),
            bottom_right: corner(&s.border_bottom_right_radius),
            bottom_left: corner(&s.border_bottom_left_radius),
        }
        .fitted(border_rect.width, border_rect.height)
    }

    /// The clip a `clip-path` basic shape puts on the box and everything it
    /// paints, as the rounded rect the painter already clips to (CSS Masking
    /// 1 §5.1). `inset()` (with `round`), `circle()` and `ellipse()` are all
    /// exactly a rounded rect; `polygon()` is its bounding box, or nothing
    /// when it has no area. The reference box is the border box unless a
    /// `padding-box`, `content-box` or `margin-box` keyword names another.
    ///
    /// `None` (paint unclipped, as before) for `none`, for shapes that are not
    /// a rounded rect (`path()`, `url()`), for a bare box keyword,
    /// and for any value this does not read. A text run, an inline box or an
    /// anonymous block is never clipped on its own: a text run carries its
    /// parent's style, and the parent's clip already covers all three. A form
    /// control is clipped like a block: eBay's visually hidden header buttons
    /// are `<button>`s with `clip-path: inset(50%)`.
    /// The legacy `clip: rect()` of an absolutely or fixed positioned box
    /// (CSS 2.1 §11.1.2): a rect from the border box's top-left corner, each
    /// `auto` side at the border edge. It clips the box and every descendant,
    /// like `clip-path`. Static and relative boxes ignore it, as in Chromium.
    /// A right side left of the left side (or bottom above top) clips all:
    /// `rect(0,0,0,0)` and `rect(1px,1px,1px,1px)` are the visually-hidden
    /// pattern on most large sites.
    pub(crate) fn clip_rect_clip(&self, layout_box: &LayoutBox) -> Option<Rect> {
        let clip = layout_box.style.clip.as_ref()?;
        if !matches!(layout_box.position, Position::Absolute | Position::Fixed) {
            return None;
        }
        if !matches!(
            layout_box.box_type,
            BoxType::Block | BoxType::Image { .. } | BoxType::FormControl(_)
        ) {
            return None;
        }
        let font_size = match layout_box.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let root = self.root_font_size;
        let border = layout_box.dimensions.border_box();
        let side = |side: &Option<Length>, auto: f32| -> f32 {
            side.as_ref().map_or(auto, |l| l.to_px(font_size, root, 0.0))
        };
        let top = side(&clip.top, 0.0);
        let right = side(&clip.right, border.width);
        let bottom = side(&clip.bottom, border.height);
        let left = side(&clip.left, 0.0);
        Some(Rect::new(
            border.x + left,
            border.y + top,
            (right - left).max(0.0),
            (bottom - top).max(0.0),
        ))
    }

    pub(crate) fn clip_path_clip(&self, layout_box: &LayoutBox) -> Option<ShapeClip> {
        // A non-replaced inline is one box at its first line fragment here,
        // and Chrome clips a wrapped inline to that first fragment too (WPT
        // clip-path-reference-box-004), so its own boxes are the reference.
        if !matches!(
            layout_box.box_type,
            BoxType::Block | BoxType::Inline | BoxType::Image { .. } | BoxType::FormControl(_)
        ) {
            return None;
        }
        // Path data is case-sensitive (`M` and `m` differ); everything else
        // is read lowercased. Lowercasing ASCII keeps the byte offsets.
        let original = layout_box.style.clip_path.trim();
        let raw = original.to_ascii_lowercase();
        if raw.is_empty() || raw == "none" {
            return None;
        }
        let d = &layout_box.dimensions;
        // A `<geometry-box>`; on an HTML box the SVG boxes fall back
        // (css-masking-1 §8.1): `fill-box` to the content box, `stroke-box`
        // and `view-box` to the border box.
        let reference_box = |keyword: &str| -> Option<Rect> {
            Some(match keyword {
                "" | "border-box" | "stroke-box" | "view-box" => d.border_box(),
                "padding-box" => d.padding_box(),
                "content-box" | "fill-box" => d.content,
                // An inline's vertical margins take no space in the line,
                // so layout leaves them at zero, but its margin box still
                // has them (WPT clip-path-inline-004). A percentage, of the
                // containing block's width, is not known here and reads 0.
                "margin-box" if matches!(layout_box.box_type, BoxType::Inline) => {
                    let s = &layout_box.style;
                    let font = match s.font_size {
                        Length::Px(px) => px,
                        _ => 16.0,
                    };
                    let v = |l: &Length| match l {
                        Length::Percent(_) => 0.0,
                        l => l.to_px(font, self.root_font_size, 0.0),
                    };
                    let m = d.margin_box();
                    let (top, bottom) = (v(&s.margin_top), v(&s.margin_bottom));
                    Rect::new(m.x, m.y - top, m.width, m.height + top + bottom)
                }
                "margin-box" => d.margin_box(),
                _ => return None,
            })
        };
        // A `<geometry-box>` alone clips to that box. Its rounding (the
        // border radius, shrunk or grown to the box) is read only for the
        // border box; a rounded element's other boxes keep the old path
        // (unclipped) rather than clip square.
        if !raw.contains('(') {
            let rect = reference_box(&raw)?;
            let radii = self.border_radius_px(layout_box);
            if radii.is_zero() {
                return Some(ShapeClip::Rounded(rect, BorderRadius::default()));
            }
            if matches!(raw.as_str(), "border-box" | "stroke-box" | "view-box") {
                return Some(ShapeClip::Rounded(rect, radii.fitted(rect.width, rect.height)));
            }
            return None;
        }
        let open = raw.find('(')?;
        let close = raw.rfind(')')?;
        if close < open {
            return None;
        }
        // `<basic-shape> <geometry-box>?` in either order.
        let mut head: Vec<&str> = raw[..open].split_whitespace().collect();
        let name = head.pop()?;
        let args = raw[open + 1..close].trim();
        let keywords: Vec<&str> = head
            .into_iter()
            .chain(raw[close + 1..].split_whitespace())
            .collect();
        let keyword = match keywords.as_slice() {
            [] => "",
            [k] => *k,
            _ => return None,
        };
        let reference = reference_box(keyword)?;
        let font_size = match layout_box.style.font_size {
            Length::Px(px) => px,
            _ => 16.0,
        };
        let root = self.root_font_size;
        let px = |token: &str, basis: f32| -> Option<f32> {
            if token == "0" {
                return Some(0.0);
            }
            rustkit_css::parse_length(token).map(|l| l.to_px(font_size, root, basis))
        };
        let (w, h) = (reference.width, reference.height);

        // `at <position>`: one or two keywords or lengths, centre by default.
        let (shape, at) = match args.find(" at ").or_else(|| args.strip_prefix("at ").map(|_| 0)) {
            Some(i) => (args[..i].trim(), Some(args[i..].trim().trim_start_matches("at").trim())),
            None => (args, None),
        };
        let centre = |at: Option<&str>| -> Option<(f32, f32)> {
            let Some(at) = at else {
                return Some((w / 2.0, h / 2.0));
            };
            let t: Vec<&str> = at.split_whitespace().collect();
            let horizontal = |s: &str| matches!(s, "left" | "right");
            let vertical = |s: &str| matches!(s, "top" | "bottom");
            let (xs, ys) = match t.as_slice() {
                [a] if vertical(a) => ("center", *a),
                [a] => (*a, "center"),
                [a, b] if vertical(a) || horizontal(b) => (*b, *a),
                [a, b] => (*a, *b),
                _ => return None,
            };
            let x = match xs {
                "left" => 0.0,
                "center" => w / 2.0,
                "right" => w,
                v => px(v, w)?,
            };
            let y = match ys {
                "top" => 0.0,
                "center" => h / 2.0,
                "bottom" => h,
                v => px(v, h)?,
            };
            Some((x, y))
        };
        // A shape radius: a length, a percentage of `basis`, or the distance
        // to the closest or farthest side along the axes given.
        let radius = |token: &str, basis: f32, near: f32, far: f32| -> Option<f32> {
            match token {
                "closest-side" => Some(near),
                "farthest-side" => Some(far),
                v => px(v, basis).map(|r| r.max(0.0)),
            }
        };

        let (rect, radii) = match name {
            // `inset()`, and `rect()` / `xywh()` (css-shapes-1 §3.1), which
            // are the same rectangle written from the top and left edges.
            "inset" | "rect" | "xywh" => {
                let (offsets, round) = match shape.find("round") {
                    Some(i) => (shape[..i].trim(), Some(shape[i + 5..].trim())),
                    None => (shape, None),
                };
                let o: Vec<&str> = offsets.split_whitespace().collect();
                let rect = match name {
                    "inset" => {
                        let (t, r, b, l) = match o.as_slice() {
                            [a] => (*a, *a, *a, *a),
                            [a, b] => (*a, *b, *a, *b),
                            [a, b, c] => (*a, *b, *c, *b),
                            [a, b, c, d] => (*a, *b, *c, *d),
                            _ => return None,
                        };
                        let (t, r, b, l) = (px(t, h)?, px(r, w)?, px(b, h)?, px(l, w)?);
                        Rect::new(
                            reference.x + l,
                            reference.y + t,
                            (w - l - r).max(0.0),
                            (h - t - b).max(0.0),
                        )
                    }
                    "rect" => {
                        // Each edge from the top or left side; `auto` is the
                        // box's own edge. A right (bottom) edge before the
                        // left (top) one is clamped to it.
                        let [t, r, b, l] = o.as_slice() else {
                            return None;
                        };
                        let edge = |v: &str, basis: f32, auto: f32| -> Option<f32> {
                            if v == "auto" {
                                Some(auto)
                            } else {
                                px(v, basis)
                            }
                        };
                        let (t, l) = (edge(t, h, 0.0)?, edge(l, w, 0.0)?);
                        let (r, b) = (edge(r, w, w)?.max(l), edge(b, h, h)?.max(t));
                        Rect::new(reference.x + l, reference.y + t, r - l, b - t)
                    }
                    _ => {
                        // `xywh(x y width height)`; a negative size is invalid.
                        let [x, y, rw, rh] = o.as_slice() else {
                            return None;
                        };
                        let (rw, rh) = (px(rw, w)?, px(rh, h)?);
                        if rw < 0.0 || rh < 0.0 {
                            return None;
                        }
                        Rect::new(reference.x + px(x, w)?, reference.y + px(y, h)?, rw, rh)
                    }
                };
                let radii = match round {
                    None => BorderRadius::default(),
                    Some(round) => {
                        // The `border-radius` shorthand: 1–4 horizontal radii,
                        // optionally `/` and 1–4 vertical ones.
                        let (hs, vs) = match round.split_once('/') {
                            Some((a, b)) => (a.trim(), b.trim()),
                            None => (round, round),
                        };
                        let four = |list: &str, basis: f32| -> Option<[f32; 4]> {
                            let v = list
                                .split_whitespace()
                                .map(|s| px(s, basis).map(|r| r.max(0.0)))
                                .collect::<Option<Vec<f32>>>()?;
                            Some(match v.as_slice() {
                                [a] => [*a, *a, *a, *a],
                                [a, b] => [*a, *b, *a, *b],
                                [a, b, c] => [*a, *b, *c, *b],
                                [a, b, c, d] => [*a, *b, *c, *d],
                                _ => return None,
                            })
                        };
                        // A percentage is of the reference box, like the
                        // offsets, not of the inset rectangle (css-shapes-1
                        // §3.1; WPT clip-path-inset-round-percent).
                        let hr = four(hs, w)?;
                        let vr = four(vs, h)?;
                        let c = |i: usize| CornerRadius { h: hr[i], v: vr[i] };
                        BorderRadius {
                            top_left: c(0),
                            top_right: c(1),
                            bottom_right: c(2),
                            bottom_left: c(3),
                        }
                        .fitted(rect.width, rect.height)
                    }
                };
                (rect, radii)
            }
            "circle" | "ellipse" => {
                let (cx, cy) = centre(at)?;
                let (near_x, far_x) = (cx.abs().min((w - cx).abs()), cx.abs().max((w - cx).abs()));
                let (near_y, far_y) = (cy.abs().min((h - cy).abs()), cy.abs().max((h - cy).abs()));
                let t: Vec<&str> = shape.split_whitespace().collect();
                let (rx, ry) = if name == "circle" {
                    // A percentage is of the reference box's normalised
                    // diagonal, sqrt(w² + h²) / sqrt(2).
                    let diagonal = (w * w + h * h).sqrt() / std::f32::consts::SQRT_2;
                    let r = match t.as_slice() {
                        [] => near_x.min(near_y),
                        [a] => radius(a, diagonal, near_x.min(near_y), far_x.max(far_y))?,
                        _ => return None,
                    };
                    (r, r)
                } else {
                    match t.as_slice() {
                        [] => (near_x, near_y),
                        [a, b] => (radius(a, w, near_x, far_x)?, radius(b, h, near_y, far_y)?),
                        _ => return None,
                    }
                };
                let rect = Rect::new(
                    reference.x + cx - rx,
                    reference.y + cy - ry,
                    2.0 * rx,
                    2.0 * ry,
                );
                let corner = CornerRadius { h: rx, v: ry };
                (
                    rect,
                    BorderRadius {
                        top_left: corner,
                        top_right: corner,
                        bottom_right: corner,
                        bottom_left: corner,
                    },
                )
            }
            "polygon" => {
                // `polygon([<fill-rule>,]? <x> <y>#)`. A polygon with no area
                // (one point, `0 0,0 0`, or collinear points) clips everything:
                // eBay hides its header "Expand Cart" buttons and "Skip to
                // main content" link with `polygon(0 0,0 0)` until `:focus`.
                // An axis-aligned rectangle is a plain rect clip; any other
                // polygon clips to its outline.
                let (even_odd, list) = fill_rule_prefix(shape);
                let points = list
                    .split(',')
                    .map(|pair| match pair.split_whitespace().collect::<Vec<_>>().as_slice() {
                        [x, y] => Some((reference.x + px(x, w)?, reference.y + px(y, h)?)),
                        _ => None,
                    })
                    .collect::<Option<Vec<(f32, f32)>>>()?;
                let twice_area: f32 = points
                    .iter()
                    .zip(points.iter().cycle().skip(1))
                    .map(|(a, b)| (a.0 - reference.x) * (b.1 - reference.y) - (b.0 - reference.x) * (a.1 - reference.y))
                    .sum();
                if twice_area.abs() < 1e-3 {
                    return Some(ShapeClip::Rounded(Rect::new(reference.x, reference.y, 0.0, 0.0), BorderRadius::default()));
                }
                return Some(ShapeClip::outline(vec![points], even_odd));
            }
            "path" => {
                // `path([<fill-rule>,]? <string>)`: SVG path data in px from
                // the reference box's top-left corner (css-shapes-1 §3.1).
                let (even_odd, data) = fill_rule_prefix(original[open + 1..close].trim());
                let data = data
                    .strip_prefix('"')
                    .and_then(|d| d.strip_suffix('"'))
                    .or_else(|| data.strip_prefix('\'').and_then(|d| d.strip_suffix('\'')))?;
                // An unparsable string invalidates the declaration: no
                // clip at all, as Chrome 148 (`path('')` included).
                if !path_data::is_valid(data) {
                    return None;
                }
                let commands = path_data::parse(data);
                let contours: Vec<Vec<(f32, f32)>> = path_data::flatten(&commands, CLIP_FLATTEN_TOLERANCE_PX)
                    .into_iter()
                    .map(|c| c.into_iter().map(|(x, y)| (reference.x + x, reference.y + y)).collect())
                    .collect();
                return Some(ShapeClip::outline(contours, even_odd));
            }
            "shape" => {
                let (even_odd, list) = fill_rule_prefix(original[open + 1..close].trim());
                let commands = shape_commands(&list.to_ascii_lowercase(), &|token, basis| px(token, basis), w, h)?;
                let contours: Vec<Vec<(f32, f32)>> = path_data::flatten(&commands, CLIP_FLATTEN_TOLERANCE_PX)
                    .into_iter()
                    .map(|c| c.into_iter().map(|(x, y)| (reference.x + x, reference.y + y)).collect())
                    .collect();
                return Some(ShapeClip::outline(contours, even_odd));
            }
            _ => return None,
        };
        Some(ShapeClip::Rounded(rect, radii))
    }

    /// The rounded clip a box imposes on its descendants, if any.
    ///
    /// The clip a box imposes on its descendants: `None` unless `overflow`
    /// is anything but `visible` on either axis (a single non-visible axis
    /// computes the other to `auto`, css-overflow-3 §3.1, so both clip). The
    /// rect is the padding box; the radius is zero for square corners.
    ///
    /// The root box never clips — its overflow propagates to the viewport —
    /// and neither does `body` while the root's overflow is `visible`, because
    /// then body's is what propagates (CSS 2.1 §11.1.1). Clipping either to its
    /// own padding box would cut the page at the first screen of content.
    pub(super) fn overflow_clip(&self, layout_box: &LayoutBox) -> Option<(Rect, BorderRadius)> {
        let s = &layout_box.style;
        let clips = s.overflow_x != rustkit_css::Overflow::Visible
            || s.overflow_y != rustkit_css::Overflow::Visible;
        if !clips {
            return None;
        }

        if self.depth == 0 {
            return None;
        }
        let is_body = layout_box
            .identity
            .as_ref()
            .map(|id| id.tag == "body")
            .unwrap_or(false);
        if is_body && self.root_overflow_visible {
            return None;
        }

        let radius = self.border_radius_px(layout_box);

        // Overflow clips to the PADDING box, and the clip's radius is the
        // border radius shrunk inward by the border it sits inside.
        let d = &layout_box.dimensions;
        let border_rect = d.border_box();
        // A padding box with no area still clips: it clips everything. The
        // chrome's collapsed sidebar is `width: 0; overflow: hidden` with its
        // sections still inside (CH2.B2), and Chromium paints none of them;
        // returning None here painted them all, unclipped, over the main
        // area. The renderer takes an empty clip as "nothing passes".
        let padding_rect = Rect::new(
            border_rect.x + d.border.left,
            border_rect.y + d.border.top,
            (border_rect.width - d.border.left - d.border_with_gutter().right).max(0.0),
            (border_rect.height - d.border.top - d.border_with_gutter().bottom).max(0.0),
        );

        // Each corner's horizontal radius shrinks by the vertical border it
        // meets and its vertical radius by the horizontal one, so unequal
        // borders give an elliptical padding edge (§5.2).
        let inner = BorderRadius {
            top_left: radius.top_left.inset(d.border.left, d.border.top),
            top_right: radius.top_right.inset(d.border_with_gutter().right, d.border.top),
            bottom_right: radius.bottom_right.inset(d.border_with_gutter().right, d.border_with_gutter().bottom),
            bottom_left: radius.bottom_left.inset(d.border.left, d.border_with_gutter().bottom),
        };

        Some((padding_rect, inner))
    }
}
