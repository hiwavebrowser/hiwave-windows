//! SCROLL-LAG-2 A2b: a gradient is baked once into a texture and drawn as a textured quad in
//! the image batch, at its place in the list (plan: docs/diagnostics/2026-12-11/
//! GRADIENT_DRAW_PATH.md, #1872).
//!
//! The texels are the CPU path's own grid and colours: one texel per strip of an axis-aligned
//! linear gradient, one per cell of every other gradient (1 px, or `ceil(sqrt(area / 100k))` px
//! past 100k px), each computed by the per-cell code the solid quads used. Sampled nearest,
//! a texel lands on exactly the pixels its quad covered.
//!
//! - **The whole rect, never the viewport.** The texture does not depend on the scroll offset;
//!   the key has no position.
//! - **Tiles of at most 8192 texels a side** (`MAX_TILE`), for both kinds.
//! - **At most `MAX_BAKE_TEXELS` texels in one bake.** A longer side coarsens.
//!   A non-finite side does not allocate.
//! - **The cache** (`GradientCache`): bakes live in the renderer's `TextureCache` under
//!   `gradient:<key>` keys with a nearest sampler (the image path's own lookup at flush), and are
//!   evicted only at the start of a frame, least recently used first, past `CACHE_BYTES`. An
//!   entry drawn this frame is never evicted before this frame's flush.
//! - **Churn.** A gradient whose key changed since the last frame at the same place on screen (an
//!   animated stop, a live resize in place), or whose look (`style`: everything but size and
//!   sub-pixel phase) was drawn last frame at another size (a centred or right-anchored box
//!   resizing, which moves as it resizes), bakes at full detail into a texture of its own
//!   outside the cache, so it never evicts static bakes; once its key holds for a frame it is
//!   cached.
//! - **Budget.** First-time static bakes share `GRADIENT_BAKE_BUDGET_TEXELS` a frame; past it a
//!   gradient draws from a coarse bake this frame and bakes fine on a later one.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use rustkit_css::{ColorF32, ColorStop, GradientDirection, RadialShape, RadialSize, StopPosition};
use rustkit_layout::{BorderRadius, Rect};

use super::Renderer;

/// Texels a frame may bake for first-time static gradients (`MeshCache`'s vertex budget, for bakes).
pub(crate) const GRADIENT_BAKE_BUDGET_TEXELS: u64 = 400_000;
/// Texels of a coarse stand-in bake for a gradient past the budget, drawn until its fine bake.
pub(crate) const GRADIENT_COARSE_TEXELS: u64 = 4_096;
/// The CPU path's cell budget: past this many px, cells grow.
const MAX_CELLS: f32 = 100_000.0;
/// The most texels one bake allocates. The quad path this replaced never looped
/// more than 32_768 visible strips; a bake covers the whole rect, so the ceiling
/// is higher, but a cast of the rect's side is not a size. `width: 1e20px` is a
/// finite f32, and `as usize` of it (or of a non-finite used size) is `usize::MAX`:
/// the strip buffer then aborts the process.
pub(crate) const MAX_BAKE_TEXELS: u64 = 1 << 20;
/// The largest texture side (wgpu's default `max_texture_dimension_2d`).
pub(crate) const MAX_TILE: usize = 8192;
/// How far, in texels, the texture coordinates are moved toward the next texel (`tiles`): past
/// the 8-bit sub-texel precision a GPU samples with, well short of any real pixel centre.
const EDGE_BIAS: f32 = 1.0 / 1024.0;
/// Bytes of cached bakes kept between frames.
const CACHE_BYTES: usize = 64 << 20;
/// Frames a churn texture is kept after its slot was last drawn.
const CHURN_KEEP_FRAMES: u64 = 2;

/// A gradient command's inputs.
#[derive(Clone, Copy)]
pub(crate) enum Spec {
    Linear { direction: GradientDirection },
    Radial { shape: RadialShape, size: RadialSize, center: (f32, f32) },
    Conic { from_angle: f32, center: (f32, f32) },
}

impl Spec {
    pub fn kind(&self) -> u8 {
        match self {
            Spec::Linear { .. } => 1,
            Spec::Radial { .. } => 2,
            Spec::Conic { .. } => 3,
        }
    }
}

/// The texels of a gradient over its rect: `cols x rows`, each `texel_w x texel_h` px from the
/// rect's origin (the last column and row may hang past the rect, as the CPU cells' grid does).
pub(crate) struct Bake {
    pub cols: usize,
    pub rows: usize,
    pub texel_w: f32,
    pub texel_h: f32,
    pub rgba: Vec<u8>,
}

impl Bake {
    pub fn texels(&self) -> u64 {
        (self.cols * self.rows) as u64
    }
}

/// One texture of a bake: its key in the texture cache, where it sits relative to the rect's
/// origin (px), and the texture coordinates that put its texels on the CPU grid.
#[derive(Clone, Debug)]
pub(crate) struct Tile {
    pub key: String,
    pub rect: [f32; 4],
    pub uv: [f32; 4],
}

/// 8-bit straight-alpha texel, rounded as the GPU rounds an f32 colour into the target: the
/// exact product `v * 255` to nearest, a half up. Computed in f64 because the f32 product
/// rounds: `0.16666667 * 255` is 42.500001 exactly but 42.5 in f32, and the GPU writes 43
/// (measured on the Mac's GPU; midpoints between stop colours land there often).
fn texel(c: Option<ColorF32>) -> [u8; 4] {
    let q = |v: f32| (v.clamp(0.0, 1.0) as f64 * 255.0).round() as u8;
    match c {
        Some(c) => [q(c.r), q(c.g), q(c.b), q(c.a)],
        None => [0, 0, 0, 0],
    }
}

/// `cap` and [`MAX_BAKE_TEXELS`], at least 2: the most texels this bake may have.
fn bake_limit(cap: Option<u64>) -> u64 {
    cap.unwrap_or(MAX_BAKE_TEXELS).clamp(2, MAX_BAKE_TEXELS)
}

/// Strips of an axis-aligned gradient: one per CSS pixel, at least 2, never past the limit.
/// A non-finite side has no pixels to sample, so it is two strips. A finite side past `u64`
/// saturates in the cast, then the clamp applies, so the `Vec` is sized from the limit.
fn axis_strips(len: f32, cap: Option<u64>) -> usize {
    let limit = bake_limit(cap);
    if !len.is_finite() {
        return 2;
    }
    (len.max(2.0) as u64).clamp(2, limit) as usize
}

/// Cells of `len` at `cell` px. A non-finite or non-positive input is one cell; a count past
/// `u64` saturates instead of wrapping into a small grid that still allocates.
fn dim_count(len: f32, cell: f32) -> u64 {
    if !len.is_finite() || !cell.is_finite() || cell <= 0.0 || len <= 0.0 {
        return 1;
    }
    let n = (len / cell).ceil();
    if !n.is_finite() || n < 1.0 {
        return 1;
    }
    if n >= u64::MAX as f32 { u64::MAX } else { (n as u64).max(1) }
}

/// The cell side the CPU path uses for `rect` (1 px up to 100k px), or a coarser one so the
/// grid has at most `cap` cells. A non-finite side is treated as 1 px so the product cannot
/// overflow.
fn cell_size(rect: Rect, cap: Option<u64>) -> f32 {
    let width = if rect.width.is_finite() && rect.width > 0.0 { rect.width } else { 1.0 };
    let height = if rect.height.is_finite() && rect.height > 0.0 { rect.height } else { 1.0 };
    let area = width * height;
    let mut cell = if area.is_finite() && area > MAX_CELLS {
        let grown = (area / MAX_CELLS).sqrt().ceil();
        if grown.is_finite() { grown.max(1.0) } else { 1.0 }
    } else {
        1.0
    };
    if let Some(cap) = cap {
        let product = dim_count(width, cell).saturating_mul(dim_count(height, cell));
        if product > cap {
            let grown = (area / cap as f32).sqrt().ceil();
            if grown.is_finite() {
                cell = cell.max(grown.max(1.0));
            }
        }
    }
    if !cell.is_finite() || cell <= 0.0 { 1.0 } else { cell }
}

/// `(cols, rows, cell)` covering `rect`, with `cols * rows` at most the bake limit.
/// The 100k-px cell is kept while it fits. Past the limit the grid is refit to the rect's
/// aspect, so a thin `1e20` px bar stays one strip high and a square stays square.
fn grid(rect: Rect, cap: Option<u64>) -> (usize, usize, f32) {
    let limit = bake_limit(cap);
    let mut cell = cell_size(rect, Some(limit));
    let mut cols = dim_count(rect.width, cell);
    let mut rows = dim_count(rect.height, cell);
    if cols.saturating_mul(rows) > limit {
        let width = if rect.width.is_finite() && rect.width > 0.0 { rect.width } else { 1.0 };
        let height = if rect.height.is_finite() && rect.height > 0.0 { rect.height } else { 1.0 };
        let aspect = (width / height).max(1.0e-12);
        let mut rows_f = (limit as f32 / aspect).sqrt().floor().max(1.0);
        let mut cols_f = (limit as f32 / rows_f).floor().max(1.0);
        if !rows_f.is_finite() || !cols_f.is_finite() {
            return (1, 1, 1.0);
        }
        while (cols_f as u64).saturating_mul(rows_f as u64) > limit && (cols_f > 1.0 || rows_f > 1.0) {
            if cols_f >= rows_f {
                cols_f = (cols_f / 2.0).max(1.0);
            } else {
                rows_f = (rows_f / 2.0).max(1.0);
            }
        }
        cols = (cols_f as u64).max(1);
        rows = (rows_f as u64).max(1);
        let fitted = (width / cols as f32).max(height / rows as f32);
        cell = if fitted.is_finite() && fitted > 0.0 { fitted } else { 1.0 };
    }
    (cols.max(1) as usize, rows.max(1) as usize, cell)
}

/// The texels a bake of `spec` over `rect` will have (for the budget), without baking.
pub(crate) fn texel_count(spec: Spec, rect: Rect, border_radius: BorderRadius) -> u64 {
    if let Spec::Linear { direction } = spec {
        let angle = direction.to_degrees();
        if border_radius.is_zero() {
            if is_horizontal(angle) {
                return axis_strips(rect.width, None) as u64;
            }
            if is_vertical(angle) {
                return axis_strips(rect.height, None) as u64;
            }
        }
    }
    let (cols, rows, _) = grid(rect, None);
    (cols as u64).saturating_mul(rows as u64)
}

fn is_horizontal(angle_deg: f32) -> bool {
    (angle_deg - 90.0).abs() < 0.1 || (angle_deg - 270.0).abs() < 0.1
}

fn is_vertical(angle_deg: f32) -> bool {
    angle_deg.abs() < 0.1 || (angle_deg - 180.0).abs() < 0.1
}

/// Bake `spec` over `rect`: the CPU path's per-strip and per-cell colours, over the whole rect.
/// `cap` bounds the texel count (a coarse bake).
pub(crate) fn bake(
    spec: Spec,
    rect: Rect,
    stops: &[ColorStop],
    repeating: bool,
    border_radius: BorderRadius,
    cap: Option<u64>,
) -> Bake {
    match spec {
        Spec::Linear { direction } => bake_linear(rect, direction, stops, repeating, border_radius, cap),
        Spec::Radial { shape, size, center } => {
            bake_radial(rect, shape, size, center, stops, repeating, border_radius, cap)
        }
        Spec::Conic { from_angle, center } => {
            bake_conic(rect, from_angle, center, stops, repeating, border_radius, cap)
        }
    }
}

fn bake_linear(
    rect: Rect,
    direction: GradientDirection,
    stops: &[ColorStop],
    repeating: bool,
    border_radius: BorderRadius,
    cap: Option<u64>,
) -> Bake {
    // As `draw_linear_gradient` set up its colours before A2b.
    let angle_deg = direction.to_degrees();
    let angle_rad = angle_deg.to_radians();
    let (sin_a, cos_a) = (angle_rad.sin(), angle_rad.cos());
    let half_width = rect.width / 2.0;
    let half_height = rect.height / 2.0;
    let gradient_half_length = (half_width * sin_a.abs() + half_height * cos_a.abs()).max(0.001);
    let has_pixel_positions = stops.iter().any(|s| s.position.as_ref().map(|p| p.is_pixels()).unwrap_or(false));
    let repeat_length_pixels = if repeating && has_pixel_positions {
        stops
            .last()
            .and_then(|s| s.position.as_ref())
            .map(|p| match p {
                StopPosition::Pixels(px) => *px,
                StopPosition::Percent(pct) => *pct * gradient_half_length * 2.0,
            })
            .unwrap_or(gradient_half_length * 2.0)
            .max(0.001)
    } else {
        gradient_half_length * 2.0
    };
    let mut normalized_stops: Vec<(f32, ColorF32)> = Vec::with_capacity(stops.len());
    for (i, stop) in stops.iter().enumerate() {
        let pos = match &stop.position {
            Some(p) => {
                if has_pixel_positions && repeating {
                    match p {
                        StopPosition::Pixels(px) => *px / repeat_length_pixels,
                        StopPosition::Percent(pct) => *pct,
                    }
                } else {
                    match p {
                        StopPosition::Percent(pct) => *pct,
                        StopPosition::Pixels(px) => *px / (gradient_half_length * 2.0),
                    }
                }
            }
            None => {
                if stops.len() == 1 {
                    0.5
                } else {
                    i as f32 / (stops.len() - 1) as f32
                }
            }
        };
        normalized_stops.push((pos, ColorF32::from_color(stop.color)));
    }
    let repeat_length = if repeating {
        1.0
    } else {
        normalized_stops.last().map(|(pos, _)| *pos).unwrap_or(1.0).max(0.001)
    };
    let apply_t = |t: f32| -> f32 {
        if repeating {
            (t.rem_euclid(repeat_length)).min(repeat_length)
        } else {
            t.clamp(0.0, 1.0)
        }
    };
    let has_radius = !border_radius.is_zero();
    let strips = |n: usize, reverse: bool| -> Vec<u8> {
        (0..n)
            .flat_map(|i| {
                let t = if reverse { 1.0 - (i as f32 + 0.5) / n as f32 } else { (i as f32 + 0.5) / n as f32 };
                texel(Some(Renderer::interpolate_color_f32(&normalized_stops, apply_t(t))))
            })
            .collect()
    };
    if !has_radius && is_horizontal(angle_deg) {
        let n = axis_strips(rect.width, cap);
        let reverse = angle_deg > 180.0;
        let span = if rect.width.is_finite() && rect.width > 0.0 { rect.width } else { n as f32 };
        return Bake { cols: n, rows: 1, texel_w: span / n as f32, texel_h: rect.height, rgba: strips(n, reverse) };
    }
    if !has_radius && is_vertical(angle_deg) {
        let n = axis_strips(rect.height, cap);
        let reverse = angle_deg < 90.0 || angle_deg > 270.0;
        let span = if rect.height.is_finite() && rect.height > 0.0 { rect.height } else { n as f32 };
        return Bake { cols: 1, rows: n, texel_w: rect.width, texel_h: span / n as f32, rgba: strips(n, reverse) };
    }
    let (cols, rows, cell) = grid(rect, cap);
    let center_x = rect.x + half_width;
    let center_y = rect.y + half_height;
    let mut rgba = Vec::with_capacity(cols * rows * 4);
    for row in 0..rows {
        for col in 0..cols {
            let cell_x = rect.x + col as f32 * cell;
            let cell_y = rect.y + row as f32 * cell;
            let cell_center_x = cell_x + cell * 0.5;
            let cell_center_y = cell_y + cell * 0.5;
            let color = (|| {
                if cell_x >= rect.x + rect.width || cell_y >= rect.y + rect.height {
                    return None;
                }
                let coverage = if has_radius {
                    let c = Renderer::point_in_rounded_rect(cell_center_x, cell_center_y, rect, border_radius);
                    if c <= 0.0 {
                        return None;
                    }
                    c
                } else {
                    1.0
                };
                let px = cell_center_x - center_x;
                let py = cell_center_y - center_y;
                let projection = px * sin_a + py * (-cos_a);
                let t = if repeating && has_pixel_positions {
                    projection / repeat_length_pixels
                } else {
                    (projection / gradient_half_length + 1.0) / 2.0
                };
                let mut color = Renderer::interpolate_color_f32(&normalized_stops, apply_t(t));
                if has_radius && coverage < 1.0 {
                    color = ColorF32::new(color.r, color.g, color.b, color.a * coverage);
                }
                Some(color)
            })();
            rgba.extend_from_slice(&texel(color));
        }
    }
    Bake { cols, rows, texel_w: cell, texel_h: cell, rgba }
}

/// The radial gradient's radii, as `draw_radial_gradient` computed them.
fn radial_radii(rect: Rect, shape: RadialShape, size: RadialSize, center: (f32, f32)) -> (f32, f32) {
    match size {
        RadialSize::ClosestSide => {
            let dx = center.0.min(1.0 - center.0) * rect.width;
            let dy = center.1.min(1.0 - center.1) * rect.height;
            match shape {
                RadialShape::Circle => (dx.min(dy), dx.min(dy)),
                RadialShape::Ellipse => (dx, dy),
            }
        }
        RadialSize::FarthestSide => {
            let dx = center.0.max(1.0 - center.0) * rect.width;
            let dy = center.1.max(1.0 - center.1) * rect.height;
            match shape {
                RadialShape::Circle => (dx.max(dy), dx.max(dy)),
                RadialShape::Ellipse => (dx, dy),
            }
        }
        RadialSize::ClosestCorner => {
            let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
            let mut min_dist = f32::INFINITY;
            for (cx_frac, cy_frac) in corners {
                let dx = (cx_frac - center.0).abs() * rect.width;
                let dy = (cy_frac - center.1).abs() * rect.height;
                min_dist = min_dist.min((dx * dx + dy * dy).sqrt());
            }
            match shape {
                RadialShape::Circle => (min_dist, min_dist),
                RadialShape::Ellipse => {
                    // css-images-3 §3.3.3: side distances scaled by sqrt(2).
                    let dx = center.0.min(1.0 - center.0) * rect.width;
                    let dy = center.1.min(1.0 - center.1) * rect.height;
                    (dx * std::f32::consts::SQRT_2, dy * std::f32::consts::SQRT_2)
                }
            }
        }
        RadialSize::FarthestCorner => {
            let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
            let mut max_dist = 0.0f32;
            for (cx_frac, cy_frac) in corners {
                let dx = (cx_frac - center.0).abs() * rect.width;
                let dy = (cy_frac - center.1).abs() * rect.height;
                max_dist = max_dist.max((dx * dx + dy * dy).sqrt());
            }
            match shape {
                RadialShape::Circle => (max_dist, max_dist),
                RadialShape::Ellipse => {
                    let dx = center.0.max(1.0 - center.0) * rect.width;
                    let dy = center.1.max(1.0 - center.1) * rect.height;
                    (dx * std::f32::consts::SQRT_2, dy * std::f32::consts::SQRT_2)
                }
            }
        }
        RadialSize::Explicit(r1, r2) => (r1, r2),
    }
}

/// The cells of the radial and conic paths: `colour(cell_center_x, cell_center_y)` for each
/// cell (clamped to the rect, as the CPU loop's `col_width`/`row_height`), with the rounded
/// coverage folded into alpha and transparent cells left out.
fn bake_cells(
    rect: Rect,
    border_radius: BorderRadius,
    cap: Option<u64>,
    colour: impl Fn(f32, f32) -> ColorF32,
) -> Bake {
    let (cols, rows, step) = grid(rect, cap);
    let mut rgba = Vec::with_capacity(cols * rows * 4);
    for row in 0..rows {
        let y = rect.y + row as f32 * step;
        let row_height = step.min(rect.y + rect.height - y);
        for col in 0..cols {
            let x = rect.x + col as f32 * step;
            let col_width = step.min(rect.x + rect.width - x);
            let cell_center_x = x + col_width / 2.0;
            let cell_center_y = y + row_height / 2.0;
            let coverage = Renderer::point_in_rounded_rect(cell_center_x, cell_center_y, rect, border_radius);
            let mut c = None;
            if coverage > 0.0 {
                let mut color = colour(cell_center_x, cell_center_y);
                if coverage < 1.0 {
                    color = ColorF32::new(color.r, color.g, color.b, color.a * coverage);
                }
                if color.a > 0.0 {
                    c = Some(color);
                }
            }
            rgba.extend_from_slice(&texel(c));
        }
    }
    Bake { cols, rows, texel_w: step, texel_h: step, rgba }
}

#[allow(clippy::too_many_arguments)]
fn bake_radial(
    rect: Rect,
    shape: RadialShape,
    size: RadialSize,
    center: (f32, f32),
    stops: &[ColorStop],
    repeating: bool,
    border_radius: BorderRadius,
    cap: Option<u64>,
) -> Bake {
    let cx = rect.x + rect.width * center.0;
    let cy = rect.y + rect.height * center.1;
    let (rx, ry) = radial_radii(rect, shape, size, center);
    let radial_gradient_length = rx.max(ry);
    let has_pixel_positions = stops.iter().any(|s| s.position.as_ref().map(|p| p.is_pixels()).unwrap_or(false));
    let mut normalized_stops: Vec<(f32, ColorF32)> = Vec::with_capacity(stops.len());
    for (i, stop) in stops.iter().enumerate() {
        let pos = match &stop.position {
            Some(p) => p.to_normalized(radial_gradient_length),
            None => {
                if stops.len() == 1 {
                    0.5
                } else {
                    i as f32 / (stops.len() - 1) as f32
                }
            }
        };
        normalized_stops.push((pos, ColorF32::from_color(stop.color)));
    }
    let repeat_length = if repeating && !normalized_stops.is_empty() {
        if has_pixel_positions {
            stops
                .last()
                .and_then(|s| s.position.as_ref())
                .map(|p| p.to_normalized(radial_gradient_length))
                .unwrap_or(1.0)
                .max(0.001)
        } else {
            normalized_stops.last().map(|(pos, _)| *pos).unwrap_or(1.0).max(0.001)
        }
    } else {
        1.0
    };
    bake_cells(rect, border_radius, cap, |x, y| {
        let dx = (x - cx) / rx.max(0.001);
        let dy = (y - cy) / ry.max(0.001);
        let t = (dx * dx + dy * dy).sqrt();
        let t_final = if repeating { t.rem_euclid(repeat_length) } else { t.clamp(0.0, 1.0) };
        Renderer::interpolate_color_f32(&normalized_stops, t_final)
    })
}

#[allow(clippy::too_many_arguments)]
fn bake_conic(
    rect: Rect,
    from_angle: f32,
    center: (f32, f32),
    stops: &[ColorStop],
    repeating: bool,
    border_radius: BorderRadius,
    cap: Option<u64>,
) -> Bake {
    let cx = rect.x + rect.width * center.0;
    let cy = rect.y + rect.height * center.1;
    let from_rad = (from_angle - 90.0).to_radians();
    let mut normalized_stops: Vec<(f32, ColorF32)> = Vec::with_capacity(stops.len());
    for (i, stop) in stops.iter().enumerate() {
        let pos = match &stop.position {
            Some(StopPosition::Percent(pct)) => *pct,
            Some(StopPosition::Pixels(px)) => *px / 360.0,
            None => {
                if stops.len() == 1 {
                    0.5
                } else {
                    i as f32 / (stops.len() - 1) as f32
                }
            }
        };
        normalized_stops.push((pos, ColorF32::from_color(stop.color)));
    }
    let repeat_length = if repeating && !normalized_stops.is_empty() {
        normalized_stops.last().map(|(pos, _)| *pos).unwrap_or(1.0).max(0.001)
    } else {
        1.0
    };
    bake_cells(rect, border_radius, cap, |x, y| {
        let angle = (y - cy).atan2(x - cx) - from_rad;
        let raw_t = (angle / std::f32::consts::TAU).rem_euclid(1.0);
        let t = if repeating { raw_t.rem_euclid(repeat_length) } else { raw_t };
        Renderer::interpolate_color_f32(&normalized_stops, t)
    })
}

/// The bake cut into tiles of at most `MAX_TILE` texels a side: (rect relative to the gradient's
/// origin, uv, w, h, rgba) for each. The texture coordinates map each tile's texels onto the CPU
/// grid: a clamped last column or row shows only the part of its texel inside the rect.
pub(crate) fn tiles(b: &Bake, rect: Rect) -> Vec<([f32; 4], [f32; 4], u32, u32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut r0 = 0;
    while r0 < b.rows {
        let r1 = (r0 + MAX_TILE).min(b.rows);
        let mut c0 = 0;
        while c0 < b.cols {
            let c1 = (c0 + MAX_TILE).min(b.cols);
            let x0 = c0 as f32 * b.texel_w;
            let y0 = r0 as f32 * b.texel_h;
            // Whole strips span the rect exactly; cells may hang past it.
            let x1 = if c1 == b.cols { rect.width } else { (c1 as f32 * b.texel_w).min(rect.width) };
            let y1 = if r1 == b.rows { rect.height } else { (r1 as f32 * b.texel_h).min(rect.height) };
            let (tw, th) = ((c1 - c0) as u32, (r1 - r0) as u32);
            // A pixel centre exactly on a cell edge (an origin at a half pixel) belongs to the
            // cell below or to the right, by the rasterizer's top-left rule for the quads the
            // texels replace; the interpolated texture coordinate lands on the edge give or take
            // its float error, so the whole mapping moves by `EDGE_BIAS` of a texel that way.
            let (du, dv) = (EDGE_BIAS / tw as f32, EDGE_BIAS / th as f32);
            let u1 = (x1 - x0) / (tw as f32 * b.texel_w);
            let v1 = (y1 - y0) / (th as f32 * b.texel_h);
            let mut px = Vec::with_capacity((tw * th * 4) as usize);
            for row in r0..r1 {
                let start = (row * b.cols + c0) * 4;
                px.extend_from_slice(&b.rgba[start..start + (c1 - c0) * 4]);
            }
            if x1 > x0 && y1 > y0 {
                out.push(([x0, y0, x1 - x0, y1 - y0], [du, dv, u1 + du, v1 + dv], tw, th, px));
            }
            c0 = c1;
        }
        r0 = r1;
    }
    out
}

/// What makes two gradients bake the same texels: everything but the position, quantised to
/// what a bake can show (lengths to 1/64 px, percent stop positions and angles to 1/65536, colours to 8 bits).
pub(crate) fn key(spec: Spec, rect: Rect, stops: &[ColorStop], repeating: bool, border_radius: BorderRadius) -> String {
    let (a, b) = hash_inputs(spec, Some(rect), stops, repeating, border_radius);
    format!("gradient:{a:016x}{b:016x}")
}

/// A gradient's look without its size or sub-pixel phase: the same element resized keeps it
/// (`GradientCache::plan`'s resize guard).
pub(crate) fn style(spec: Spec, stops: &[ColorStop], repeating: bool, border_radius: BorderRadius) -> u64 {
    hash_inputs(spec, None, stops, repeating, border_radius).0
}

/// The rect's size as the key quantises it.
pub(crate) fn size_of(rect: Rect) -> (i64, i64) {
    ((rect.width * 64.0).round() as i64, (rect.height * 64.0).round() as i64)
}

fn hash_inputs(
    spec: Spec,
    rect: Option<Rect>,
    stops: &[ColorStop],
    repeating: bool,
    border_radius: BorderRadius,
) -> (u64, u64) {
    let len = |v: f32| (v * 64.0).round() as i64;
    let fine = |v: f32| (v * 65536.0).round() as i64;
    let mut h = DefaultHasher::new();
    let mut h2 = DefaultHasher::new();
    let mut feed = |x: i64| {
        x.hash(&mut h);
        (x ^ 0x5bd1_e995).hash(&mut h2);
    };
    match spec {
        Spec::Linear { direction } => {
            feed(1);
            feed(fine(direction.to_degrees()));
        }
        Spec::Radial { shape, size, center } => {
            feed(2);
            feed(matches!(shape, RadialShape::Circle) as i64);
            let (kind, a, b) = match size {
                RadialSize::ClosestSide => (0, 0.0, 0.0),
                RadialSize::FarthestSide => (1, 0.0, 0.0),
                RadialSize::ClosestCorner => (2, 0.0, 0.0),
                RadialSize::FarthestCorner => (3, 0.0, 0.0),
                RadialSize::Explicit(a, b) => (4, a, b),
            };
            feed(kind);
            feed(len(a));
            feed(len(b));
            feed(fine(center.0));
            feed(fine(center.1));
        }
        Spec::Conic { from_angle, center } => {
            feed(3);
            feed(fine(from_angle));
            feed(fine(center.0));
            feed(fine(center.1));
        }
    }
    if let Some(rect) = rect {
        feed(len(rect.width));
        feed(len(rect.height));
        // The sub-pixel phase of the origin moves the cell grid's float sums; keep it in the key.
        feed(len(rect.x.fract()));
        feed(len(rect.y.fract()));
    }
    feed(repeating as i64);
    for corner in [border_radius.top_left, border_radius.top_right, border_radius.bottom_right, border_radius.bottom_left] {
        feed(len(corner.h));
        feed(len(corner.v));
    }
    feed(stops.len() as i64);
    for s in stops {
        feed(s.color.r as i64);
        feed(s.color.g as i64);
        feed(s.color.b as i64);
        feed((s.color.a * 255.0).round() as i64);
        match s.position {
            None => feed(-1),
            Some(StopPosition::Percent(p)) => {
                // 1/65536 of the gradient: a 4096 px gradient's stop moving 0.03 % (1.2 px) is a
                // new key. Coarser buckets drew an animated hard stop from a stale bake.
                feed(0);
                feed(fine(p));
            }
            Some(StopPosition::Pixels(p)) => {
                feed(1);
                feed(len(p));
            }
        }
    }
    (h.finish(), h2.finish())
}

/// A cached bake.
pub(crate) struct Entry {
    pub tiles: Vec<Tile>,
    pub bytes: usize,
    pub used: u64,
}

/// A place on screen a gradient was drawn at: its kind, its origin (whole px, after the
/// transform) and how many gradients of the kind came before at that origin this frame.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Slot {
    kind: u8,
    x: i32,
    y: i32,
    n: u32,
}

impl Slot {
    fn name(&self) -> String {
        format!("{}_{}_{}_{}", self.kind, self.x, self.y, self.n)
    }
}

struct SlotState {
    key: String,
    seen: u64,
    /// The frame the slot's path (cached or churn) was last chosen, and which.
    decided: u64,
    churn: bool,
}

/// The sizes one gradient style was drawn at in its last two frames.
#[derive(Default)]
struct StyleSizes {
    frame: u64,
    now: Vec<(i64, i64)>,
    before: Vec<(i64, i64)>,
}

/// Distinct sizes kept per style a frame (a page of same-style buttons in many widths).
const STYLE_SIZES: usize = 64;

/// The renderer's baked gradients (see the module doc).
#[derive(Default)]
pub(crate) struct GradientCache {
    pub entries: HashMap<String, Entry>,
    slots: HashMap<Slot, SlotState>,
    /// Gradients at each (kind, x, y) this frame, for `Slot::n`.
    at: HashMap<(u8, i32, i32), u32>,
    /// Churn and coarse textures (outside the cache), by texture key: last frame drawn.
    transient: HashMap<String, u64>,
    /// By `style`: the sizes it was drawn at this frame and the frame before (the resize guard).
    styles: HashMap<u64, StyleSizes>,
    frame: u64,
    budget_left: u64,
    pub coarse: u32,
    pub inserts: u64,
}

/// What a draw needs from the cache: where its tiles are, and whether it must bake first.
pub(crate) enum Plan {
    Cached(Vec<Tile>),
    /// Bake and keep in the cache under the key.
    Insert,
    /// Bake at full detail into this slot's own textures (prefix), outside the cache.
    Churn(String),
    /// Bake at most `GRADIENT_COARSE_TEXELS` into a texture used this frame only (prefix).
    Coarse(String),
}

impl GradientCache {
    /// A new frame: the budget starts over, and what was not drawn lately goes. Returns the
    /// texture keys to drop from the texture cache.
    pub fn begin_frame(&mut self) -> Vec<String> {
        self.frame += 1;
        self.budget_left = GRADIENT_BAKE_BUDGET_TEXELS;
        self.coarse = 0;
        self.at.clear();
        let frame = self.frame;
        let mut gone = Vec::new();
        // Least recently used first, past the byte cap; nothing drawn this frame yet, and an
        // entry drawn in an earlier frame has been flushed with it.
        let mut bytes: usize = self.entries.values().map(|e| e.bytes).sum();
        if bytes > CACHE_BYTES {
            let mut order: Vec<(u64, String)> = self.entries.iter().map(|(k, e)| (e.used, k.clone())).collect();
            order.sort();
            for (_, k) in order {
                if bytes <= CACHE_BYTES {
                    break;
                }
                if let Some(e) = self.entries.remove(&k) {
                    bytes -= e.bytes;
                    gone.extend(e.tiles.into_iter().map(|t| t.key));
                }
            }
        }
        self.slots.retain(|_, s| s.seen + CHURN_KEEP_FRAMES >= frame);
        self.styles.retain(|_, s| s.frame + CHURN_KEEP_FRAMES >= frame);
        self.transient.retain(|k, used| {
            let keep = *used + CHURN_KEEP_FRAMES >= frame;
            if !keep {
                gone.push(k.clone());
            }
            keep
        });
        gone
    }

    /// A walk of the frame's list starts (the glyph atlas can make a frame walk again): slots
    /// count from 0 again, so a second walk finds the first walk's choices.
    pub fn begin_walk(&mut self) {
        self.at.clear();
    }

    /// The path for a gradient of `kind` with `key` (and `style`, at `size`: `style`,
    /// `size_of`), drawn at `origin` (screen px), whose bake would have `texels`.
    pub fn plan(&mut self, kind: u8, origin: (f32, f32), key: &str, style: u64, size: (i64, i64), texels: u64) -> Plan {
        let frame = self.frame;
        // The resize guard, by look rather than place: a style drawn last frame, but not at this
        // size, is an element being resized (a centred or right-anchored box moves as it
        // resizes, so its place is new every frame). A same-style gradient first seen at a new
        // size costs one churn bake before it is cached.
        let resized = {
            let s = self.styles.entry(style).or_default();
            if s.frame != frame {
                s.before = if s.frame + 1 == frame { std::mem::take(&mut s.now) } else { Vec::new() };
                s.now.clear();
                s.frame = frame;
            }
            if !s.now.contains(&size) && s.now.len() < STYLE_SIZES {
                s.now.push(size);
            }
            !s.before.is_empty() && !s.before.contains(&size)
        };
        let (x, y) = (origin.0.round() as i32, origin.1.round() as i32);
        let n = self.at.entry((kind, x, y)).or_insert(0);
        let slot = Slot { kind, x, y, n: *n };
        *n += 1;
        let prev = self.slots.get(&slot);
        let plan = if let Some(e) = self.entries.get_mut(key) {
            e.used = frame;
            Plan::Cached(e.tiles.clone())
        } else if prev.is_some_and(|p| p.decided == frame && p.key == key) {
            // The frame walked again (the glyph atlas started over): the same choice.
            if prev.unwrap().churn {
                Plan::Churn(format!("gradient-churn:{}", slot.name()))
            } else {
                Plan::Insert
            }
        } else if resized || prev.is_some_and(|p| p.key != key && p.seen + 1 >= frame) {
            // Changed since the last frame at this place (an animation, a live resize in place),
            // or this look was drawn last frame at another size (a resize that moves the box).
            Plan::Churn(format!("gradient-churn:{}", slot.name()))
        } else if texels <= self.budget_left || self.budget_left == GRADIENT_BAKE_BUDGET_TEXELS {
            self.budget_left = self.budget_left.saturating_sub(texels);
            Plan::Insert
        } else {
            self.coarse += 1;
            Plan::Coarse(format!("gradient-coarse:{}", self.coarse))
        };
        let churn = matches!(plan, Plan::Churn(_));
        self.slots.insert(slot, SlotState { key: key.to_string(), seen: frame, decided: frame, churn });
        plan
    }

    /// A churn or coarse texture drawn this frame.
    pub fn touch_transient(&mut self, texture_key: &str) {
        self.transient.insert(texture_key.to_string(), self.frame);
    }

    pub fn insert(&mut self, key: String, tiles: Vec<Tile>, bytes: usize) {
        self.inserts += 1;
        self.entries.insert(key, Entry { tiles, bytes, used: self.frame });
    }
}

#[cfg(test)]
mod alloc_cap_tests {
    use super::*;
    use rustkit_css::Color;

    fn stops() -> [ColorStop; 2] {
        [
            ColorStop::new(Color::from_rgb(255, 0, 0), Some(0.0)),
            ColorStop::new(Color::from_rgb(0, 0, 255), Some(1.0)),
        ]
    }

    #[test]
    fn a_normal_horizontal_gradient_is_one_texel_per_pixel() {
        let rect = Rect::new(0.0, 0.0, 8.0, 4.0);
        let spec = Spec::Linear { direction: GradientDirection::ToRight };
        assert_eq!(texel_count(spec, rect, BorderRadius::default()), 8);
        let baked = bake(spec, rect, &stops(), false, BorderRadius::default(), None);
        assert_eq!((baked.cols, baked.rows, baked.rgba.len()), (8, 1, 32));
    }

    #[test]
    fn a_normal_diagonal_gradient_keeps_one_cell_per_pixel_under_the_cell_budget() {
        let rect = Rect::new(0.0, 0.0, 32.0, 24.0);
        let spec = Spec::Linear { direction: GradientDirection::ToBottomRight };
        assert_eq!(texel_count(spec, rect, BorderRadius::default()), 32 * 24);
    }

    #[test]
    fn a_coarse_cap_still_bounds_an_axis_aligned_bake() {
        let rect = Rect::new(0.0, 0.0, 10_000.0, 40.0);
        let baked = bake(
            Spec::Linear { direction: GradientDirection::ToRight },
            rect,
            &stops(),
            false,
            BorderRadius::default(),
            Some(64),
        );
        assert!(baked.texels() <= 64 && baked.texels() >= 2, "{}", baked.texels());
    }

    /// `width: 1e20px` and a non-finite used size. The quad path only walked the
    /// visible strips; the bake casts the whole side. Uncapped, that cast is
    /// `usize::MAX` and the strip buffer aborts the process.
    #[test]
    fn an_enormous_or_non_finite_gradient_stays_within_the_texel_cap() {
        let samples = stops();
        let radius = BorderRadius::default();
        let cases = [
            (1.0e20, 40.0, GradientDirection::ToRight),
            (40.0, 1.0e20, GradientDirection::ToBottom),
            (f32::INFINITY, 10.0, GradientDirection::ToRight),
            (f32::NAN, 10.0, GradientDirection::ToBottom),
            (1.0e20, 1.0e20, GradientDirection::ToBottomRight),
            (1.0e20, 40.0, GradientDirection::ToBottomRight),
        ];
        for (w, h, dir) in cases {
            let rect = Rect::new(0.0, 0.0, w, h);
            let spec = Spec::Linear { direction: dir };
            let n = texel_count(spec, rect, radius);
            assert!(n >= 1 && n <= MAX_BAKE_TEXELS, "{w}x{h} {dir:?}: counted {n}");
            let baked = bake(spec, rect, &samples, false, radius, None);
            assert!(baked.texels() <= MAX_BAKE_TEXELS, "{w}x{h} {dir:?}: baked {}", baked.texels());
            assert_eq!(baked.rgba.len() as u64, baked.texels() * 4);
            // Tiling indexes the bake; a short buffer panics here.
            let _ = tiles(&baked, rect);
        }
    }
}
