use super::{BorderRadius, CornerRadius, DisplayCommand, DisplayList};
use crate::{BoxType, EdgeSizes, LayoutBox, Position, Rect};
use rustkit_css::{Color, Float};

impl DisplayList {
    /// Render borders.
    pub(super) fn render_borders(&mut self, layout_box: &LayoutBox) {
        let d = &layout_box.dimensions;
        if d.border == EdgeSizes::default() {
            return;
        }
        let radius = self.border_radius_px(layout_box);
        let widths = [d.border.top, d.border.right, d.border.bottom, d.border.left];
        self.paint_border_ring(&layout_box.style, d.border_box(), widths, radius);
    }

    /// A border ring of `widths` (top, right, bottom, left) on the border
    /// box `bb`, in `s`'s border colours and styles, with corner `radius`.
    /// `render_borders` paints a box's border with it, and a form control,
    /// whose border is inside its content rect, paints its author frame
    /// with it (`render_form_control`).
    pub(crate) fn paint_border_ring(
        &mut self,
        s: &rustkit_css::ComputedStyle,
        bb: Rect,
        widths: [f32; 4],
        radius: BorderRadius,
    ) {

        // Rounded corners: one command, so the renderer can curve both
        // edges of the ring. The strips below painted a square frame around
        // a rounded background (rounded-corners §5). Solid rings only: the
        // ring command has no dash pattern, so a rounded dashed/dotted border
        // keeps the per-side path below (square corners, correct dashes).
        let all_solid = [
            s.border_top_style,
            s.border_right_style,
            s.border_bottom_style,
            s.border_left_style,
        ]
        .iter()
        .all(|st| matches!(st, rustkit_css::BorderStyle::Solid | rustkit_css::BorderStyle::None));
        if !radius.is_zero() && all_solid && widths.iter().any(|w| *w > 0.0) {
            self.commands.push(DisplayCommand::RoundedBorder {
                rect: bb,
                widths,
                colors: [
                    s.border_top_color,
                    s.border_right_color,
                    s.border_bottom_color,
                    s.border_left_color,
                ],
                radius,
            });
            return;
        }

        // Render each border side separately for correct colors. A side is
        // a strip along the whole border-box edge (corners overlap, as the
        // solid path always has); dashed/dotted sides are split into dashes
        // along it (see border_dash_pattern).
        let sides = [
            // (thickness, color, style, strip rect, horizontal)
            (
                widths[0],
                s.border_top_color,
                s.border_top_style,
                Rect::new(bb.x, bb.y, bb.width, widths[0]),
                true,
            ),
            (
                widths[1],
                s.border_right_color,
                s.border_right_style,
                Rect::new(bb.right() - widths[1], bb.y, widths[1], bb.height),
                false,
            ),
            (
                widths[2],
                s.border_bottom_color,
                s.border_bottom_style,
                Rect::new(bb.x, bb.bottom() - widths[2], bb.width, widths[2]),
                true,
            ),
            (
                widths[3],
                s.border_left_color,
                s.border_left_style,
                Rect::new(bb.x, bb.y, widths[3], bb.height),
                false,
            ),
        ];
        for (thickness, color, style, strip, horizontal) in sides {
            if thickness <= 0.0 {
                continue;
            }
            let length = if horizontal { strip.width } else { strip.height };
            let Some((dash, gap)) = border_dash_pattern(style, thickness, length) else {
                self.commands.push(DisplayCommand::SolidColor(color, strip));
                continue;
            };
            let mut offset = 0.0;
            while offset < length - 0.01 {
                let run = dash.min(length - offset);
                let rect = if horizontal {
                    Rect::new(strip.x + offset, strip.y, run, strip.height)
                } else {
                    Rect::new(strip.x, strip.y + offset, strip.width, run)
                };
                self.commands.push(DisplayCommand::SolidColor(color, rect));
                offset += dash + gap;
            }
        }
    }
}

/// The box an outline goes around: the border box, and for an inline box
/// what its inline content reaches as well.
pub(super) fn outline_box(layout_box: &LayoutBox) -> Rect {
    let mut rect = layout_box.dimensions.border_box();
    // A table's ring goes around its wrapper: the grid and its captions'
    // margin boxes (Chromium).
    if matches!(layout_box.style.display, rustkit_css::Display::Table | rustkit_css::Display::InlineTable) {
        for caption in &layout_box.children {
            if caption.style.display == rustkit_css::Display::TableCaption {
                let reach = caption.dimensions.margin_box();
                let (right, bottom) = (rect.right().max(reach.right()), rect.bottom().max(reach.bottom()));
                rect.x = rect.x.min(reach.x);
                rect.y = rect.y.min(reach.y);
                rect.width = right - rect.x;
                rect.height = bottom - rect.y;
            }
        }
    }
    if matches!(layout_box.box_type, BoxType::Inline) {
        for child in &layout_box.children {
            if child.position == Position::Static && child.float == Float::None {
                let reach = outline_box(child);
                let (right, bottom) = (rect.right().max(reach.right()), rect.bottom().max(reach.bottom()));
                rect.x = rect.x.min(reach.x);
                rect.y = rect.y.min(reach.y);
                rect.width = right - rect.x;
                rect.height = bottom - rect.y;
            }
        }
    }
    rect
}

pub(super) fn inset(rect: Rect, by: f32) -> Rect {
    Rect::new(
        rect.x + by,
        rect.y + by,
        (rect.width - 2.0 * by).max(0.0),
        (rect.height - 2.0 * by).max(0.0),
    )
}

pub(super) fn at_least(corner: CornerRadius, r: f32) -> CornerRadius {
    CornerRadius { h: corner.h.max(r), v: corner.v.max(r) }
}

pub(super) fn shrunk(radius: BorderRadius, by: f32) -> BorderRadius {
    let less = |c: CornerRadius| CornerRadius { h: (c.h - by).max(0.0), v: (c.v - by).max(0.0) };
    BorderRadius {
        top_left: less(radius.top_left),
        top_right: less(radius.top_right),
        bottom_right: less(radius.bottom_right),
        bottom_left: less(radius.bottom_left),
    }
}

/// The dark and the light side of Chromium's `inset`/`outset`/`groove`/`ridge`.
/// The dark is the colour less a third of its brightness (each channel in
/// 256ths, floored), which takes a very dark colour to black; the light side
/// is the colour itself, unless that is nearly black, when it is brightened
/// by a third. Black's light side is 0x545454. Read off Chromium's frames on
/// eight colours.
pub(super) fn three_d_colors(color: Color) -> (Color, Color) {
    let channels = [color.r, color.g, color.b].map(|c| c as f32 / 255.0);
    let value = channels.iter().cloned().fold(0.0_f32, f32::max);
    let scaled = |multiplier: f32| {
        let [r, g, b] = channels.map(|c| ((c * multiplier * 256.0).floor()).min(255.0) as u8);
        Color { r, g, b, a: color.a }
    };
    let dark = if value > 0.33 { scaled((value - 0.33) / value) } else { Color { r: 0, g: 0, b: 0, a: color.a } };
    let squared: i32 = [color.r, color.g, color.b].iter().map(|c| (*c as i32).pow(2)).sum();
    let light = if value <= 0.0 {
        Color { r: 0x54, g: 0x54, b: 0x54, a: color.a }
    } else if squared < 3 * 0x20 * 0x20 {
        scaled((value + 0.33).min(1.0) / value)
    } else {
        color
    };
    (dark, light)
}

/// A ring `width` thick inside `outer`, colours top, right, bottom, left.
/// Its parts do not overlap: a translucent ring blends once at the corners.
pub(super) fn outline_ring(
    out: &mut Vec<DisplayCommand>,
    outer: Rect,
    width: f32,
    colors: [Color; 4],
    radius: BorderRadius,
) {
    if !radius.is_zero() {
        out.push(DisplayCommand::RoundedBorder {
            rect: outer,
            widths: [width; 4],
            colors,
            radius: radius.fitted(outer.width, outer.height),
        });
        return;
    }
    let (x, y, w, h) = (outer.x, outer.y, outer.width, outer.height);
    let (across, down) = (width.min(w / 2.0), width.min(h / 2.0));
    if colors.iter().all(|c| *c == colors[0]) {
        let strips = [
            Rect::new(x, y, w, down),
            Rect::new(x, y + h - down, w, down),
            Rect::new(x, y + down, across, h - 2.0 * down),
            Rect::new(x + w - across, y + down, across, h - 2.0 * down),
        ];
        for strip in strips {
            if strip.width > 0.0 && strip.height > 0.0 {
                out.push(DisplayCommand::SolidColor(colors[0], strip));
            }
        }
        return;
    }
    // Sides of different colours meet on the diagonal.
    let (l, t, r, b) = (x, y, x + w, y + h);
    let (il, it, ir, ib) = (l + across, t + down, r - across, b - down);
    let sides = [
        vec![(l, t), (r, t), (ir, it), (il, it)],
        vec![(r, t), (r, b), (ir, ib), (ir, it)],
        vec![(r, b), (l, b), (il, ib), (ir, ib)],
        vec![(l, b), (l, t), (il, it), (il, ib)],
    ];
    for (points, color) in sides.into_iter().zip(colors) {
        out.push(DisplayCommand::FillPolygon { points, color });
    }
}

/// A dashed or dotted ring, side by side. A dash outside `visible` (what
/// the clips let through) is not drawn: a long list of dashed rows in a
/// scroller drew every dash of every row (#867 R1).
pub(super) fn outline_dashes(
    out: &mut Vec<DisplayCommand>,
    outer: Rect,
    width: f32,
    color: Color,
    style: rustkit_css::BorderStyle,
    visible: Option<Rect>,
) {
    let shows = |r: &Rect| {
        visible.is_none_or(|v| r.x < v.right() && r.right() > v.x && r.y < v.bottom() && r.bottom() > v.y)
    };
    let (x, y, w, h) = (outer.x, outer.y, outer.width, outer.height);
    let (across, down) = (width.min(w / 2.0), width.min(h / 2.0));
    for (strip, horizontal) in [
        (Rect::new(x, y, w, down), true),
        (Rect::new(x, y + h - down, w, down), true),
        (Rect::new(x, y + down, across, h - 2.0 * down), false),
        (Rect::new(x + w - across, y + down, across, h - 2.0 * down), false),
    ] {
        let length = if horizontal { strip.width } else { strip.height };
        if length <= 0.0 || !shows(&strip) {
            continue;
        }
        let Some((dash, gap)) = border_dash_pattern(style, width, length) else {
            out.push(DisplayCommand::SolidColor(color, strip));
            continue;
        };
        let mut at = 0.0;
        while at < length - 0.01 {
            let run = dash.min(length - at);
            let rect = if horizontal {
                Rect::new(strip.x + at, strip.y, run, strip.height)
            } else {
                Rect::new(strip.x, strip.y + at, strip.width, run)
            };
            if shows(&rect) {
                out.push(DisplayCommand::SolidColor(color, rect));
            }
            at += dash + gap;
        }
    }
}

/// Blink's dash pattern for one border side of `length` px
/// (`StrokeData::SetupPaintDashPathEffect` + `SelectBestDashGap`): a dashed
/// side draws dashes of 2x its thickness with 1x gaps (3x / 2x under 3px),
/// a dotted side 1x / 1x; the gap is then stretched or squeezed so the side
/// starts AND ends on a whole dash, choosing the dash count whose gap is
/// nearest the nominal one. A side too short for two dashes paints solid.
/// Returns `(dash, gap)`, or `None` for a solid side.
///
/// Thick dotted borders are round dots in Chrome; they are square here.
pub(crate) fn border_dash_pattern(
    style: rustkit_css::BorderStyle,
    thickness: f32,
    length: f32,
) -> Option<(f32, f32)> {
    let (dash, gap) = match style {
        // `None` never reaches paint with a width (the cascade zeroes it).
        rustkit_css::BorderStyle::Solid | rustkit_css::BorderStyle::None => return None,
        rustkit_css::BorderStyle::Dashed if thickness < 3.0 => (thickness * 3.0, thickness * 2.0),
        rustkit_css::BorderStyle::Dashed => (thickness * 2.0, thickness),
        rustkit_css::BorderStyle::Dotted => (thickness, thickness),
    };
    if dash <= 0.0 || length <= dash * 2.0 {
        return None;
    }
    let min_dashes = ((length + gap) / (dash + gap)).floor();
    let max_dashes = min_dashes + 1.0;
    let min_gap = if min_dashes > 1.0 {
        (length - min_dashes * dash) / (min_dashes - 1.0)
    } else {
        f32::INFINITY
    };
    let max_gap = (length - max_dashes * dash) / (max_dashes - 1.0);
    let best = if max_gap <= 0.0 || (min_gap - gap).abs() < (max_gap - gap).abs() {
        min_gap
    } else {
        max_gap
    };
    Some((dash, best))
}
