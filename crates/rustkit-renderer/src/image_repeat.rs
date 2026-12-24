//! Repeating raster backgrounds and masks cover the box with one texture
//! coordinate range. The sampler wraps only the repeating axes, including
//! the bilinear footprint across a tile boundary. Spaced tiles have gaps
//! and keep the individual placement path.

use super::{clip_textured_rect, BackgroundRepeat, BackgroundSize, Rect, TextureCache};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sampling {
    Clamp,
    X,
    Y,
    Both,
}

/// Keep the regular binding for ordinary images, canvas and gradients.
/// Create each additional sampler once per device and each additional
/// binding only for a texture that actually needs that repeat mode.
pub(super) struct Repeats<T> {
    x: OnceLock<T>,
    y: OnceLock<T>,
    both: OnceLock<T>,
}

impl<T> Default for Repeats<T> {
    fn default() -> Self {
        Self {
            x: OnceLock::new(),
            y: OnceLock::new(),
            both: OnceLock::new(),
        }
    }
}

impl TextureCache {
    pub(super) fn image_binding(
        &self,
        device: &wgpu::Device,
        url: &str,
        sampling: Sampling,
    ) -> Option<&wgpu::BindGroup> {
        use wgpu::AddressMode::{ClampToEdge, Repeat};
        let cached = self.get(url)?;
        let groups = || cached.repeat_groups.get_or_init(Default::default);
        let samplers = &self.repeat_samplers;
        let (group, sampler, u, v) = match sampling {
            Sampling::Clamp => return Some(&cached.bind_group),
            Sampling::X => (&groups().x, &samplers.x, Repeat, ClampToEdge),
            Sampling::Y => (&groups().y, &samplers.y, ClampToEdge, Repeat),
            Sampling::Both => (&groups().both, &samplers.both, Repeat, Repeat),
        };
        Some(group.get_or_init(|| {
            let sampler = sampler.get_or_init(|| {
                device.create_sampler(&wgpu::SamplerDescriptor {
                    address_mode_u: u,
                    address_mode_v: v,
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    ..Default::default()
                })
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("repeating image"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&cached.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        }))
    }
}

/// The visible destination and UVs before the renderer applies transforms
/// and overflow clipping. Keep phase local even for large CSS offsets.
pub(super) fn quad(
    bounds: Rect,
    size: &BackgroundSize,
    position: (f32, f32),
    offset: (f32, f32),
    repeat: BackgroundRepeat,
    natural: (f32, f32),
) -> Option<(Rect, [f32; 4], Sampling)> {
    if !(bounds.width > 0.0 && bounds.height > 0.0 && natural.0 > 0.0 && natural.1 > 0.0) {
        return None;
    }
    let (w, h) = size.compute_size(bounds, natural.0, natural.1);
    if ![bounds.width, bounds.height, w, h]
        .iter()
        .all(|n| n.is_finite() && *n > 0.0)
    {
        return None;
    }
    let sampling = match repeat {
        BackgroundRepeat::Repeat | BackgroundRepeat::Round => Sampling::Both,
        BackgroundRepeat::RepeatX => Sampling::X,
        BackgroundRepeat::RepeatY => Sampling::Y,
        BackgroundRepeat::NoRepeat => Sampling::Clamp,
        BackgroundRepeat::Space => return None,
    };
    let axis = |length: f32, tile: f32, fraction: f32, shift: f32, wrap: bool| {
        // Round: the tile is rescaled to fit a whole number of times, then positioned like any
        // repeating tile, so `background-position` is a phase (the tiles keep their count).
        let (tile, count) = if repeat == BackgroundRepeat::Round {
            let count = (length / tile).round().max(1.0);
            (length / count, count)
        } else {
            (tile, length / tile)
        };
        let start = (length - tile) * fraction + shift;
        if wrap {
            let phase = (-start).rem_euclid(tile) / tile;
            (0.0, length, phase, phase + count)
        } else {
            (start, tile, 0.0, 1.0)
        }
    };
    let (x, width, left, right) = axis(
        bounds.width,
        w,
        position.0,
        offset.0,
        matches!(sampling, Sampling::X | Sampling::Both),
    );
    let (y, height, top, bottom) = axis(
        bounds.height,
        h,
        position.1,
        offset.1,
        matches!(sampling, Sampling::Y | Sampling::Both),
    );
    let rect = Rect::new(bounds.x + x, bounds.y + y, width, height);
    let uv = [left, top, right, bottom];
    if !rect.x.is_finite() || !rect.y.is_finite() || !uv.iter().all(|n| n.is_finite()) {
        return None;
    }
    let (rect, uv) = clip_textured_rect(Some(bounds), rect, uv)?;
    Some((rect, uv, sampling))
}

/// A clipped piece's UVs with whole tiles taken off the wrapping axes: the sampler repeats, so the
/// texels are the same, but the values the GPU interpolates across the piece stay small (a far piece
/// of a 50,000 px box would otherwise carry UVs in the tens of thousands, where an `f32` is coarse).
pub(super) fn rebase(tex: [f32; 4], sampling: Sampling) -> [f32; 4] {
    let [mut left, mut top, mut right, mut bottom] = tex;
    if matches!(sampling, Sampling::X | Sampling::Both) {
        let whole = left.min(right).floor();
        (left, right) = (left - whole, right - whole);
    }
    if matches!(sampling, Sampling::Y | Sampling::Both) {
        let whole = top.min(bottom).floor();
        (top, bottom) = (top - whole, bottom - whole);
    }
    [left, top, right, bottom]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustkit_layout::BackgroundSize;

    fn size(w: f32, h: f32) -> BackgroundSize {
        BackgroundSize::Explicit { width: Some(w), height: Some(h) }
    }

    const BOX: fn() -> Rect = || Rect::new(10.0, 20.0, 120.0, 80.0);

    /// `repeat` tiles of a 6x4 image at 17x11 px: one quad over the box, the phase in the UVs.
    #[test]
    fn a_repeat_is_one_quad_whose_uvs_carry_the_position() {
        let (rect, uv, sampling) =
            quad(BOX(), &size(17.0, 11.0), (0.0, 0.0), (5.0, 3.0), BackgroundRepeat::Repeat, (6.0, 4.0)).unwrap();
        assert_eq!(sampling, Sampling::Both);
        assert_eq!((rect.x, rect.y, rect.width, rect.height), (10.0, 20.0, 120.0, 80.0));
        // The first tile starts 5 px in, so the box's left edge shows the last 12 px of the previous tile.
        assert!((uv[0] - 12.0 / 17.0).abs() < 1e-5, "{uv:?}");
        assert!((uv[2] - (12.0 / 17.0 + 120.0 / 17.0)).abs() < 1e-4, "{uv:?}");
        assert!((uv[1] - 8.0 / 11.0).abs() < 1e-5, "{uv:?}");
    }

    /// `round` rescales the tile to a whole count (7 across, 7 down here) and then positions it like a
    /// repeating tile: the position is a phase, the count stays.
    #[test]
    fn round_keeps_its_count_and_takes_the_position_as_a_phase() {
        let tile_w = 120.0 / 7.0;
        let (_, uv, sampling) =
            quad(BOX(), &size(17.0, 11.0), (0.0, 0.0), (5.0, 3.0), BackgroundRepeat::Round, (6.0, 4.0)).unwrap();
        assert_eq!(sampling, Sampling::Both);
        let phase = (tile_w - 5.0) / tile_w;
        assert!((uv[0] - phase).abs() < 1e-5, "{uv:?}");
        assert!((uv[2] - uv[0] - 7.0).abs() < 1e-4, "seven tiles across: {uv:?}");
        assert!((uv[3] - uv[1] - 7.0).abs() < 1e-4, "seven tiles down: {uv:?}");
        // With no position the phase is zero, as before.
        let (_, uv0, _) =
            quad(BOX(), &size(17.0, 11.0), (0.0, 0.0), (0.0, 0.0), BackgroundRepeat::Round, (6.0, 4.0)).unwrap();
        assert_eq!((uv0[0], uv0[1]), (0.0, 0.0));
        // Centred, an even count puts half a tile at the edge.
        let even = Rect::new(0.0, 0.0, 100.0, 100.0);
        let (_, uvc, _) =
            quad(even, &size(50.0, 50.0), (0.5, 0.5), (0.0, 0.0), BackgroundRepeat::Round, (6.0, 4.0)).unwrap();
        assert!((uvc[0] - 0.5).abs() < 1e-5 && (uvc[2] - uvc[0] - 2.0).abs() < 1e-5, "{uvc:?}");
    }

    /// repeat-x wraps only x: y is one clamped tile at its position.
    #[test]
    fn repeat_x_clamps_y() {
        let (rect, uv, sampling) =
            quad(BOX(), &size(17.0, 11.0), (0.0, 0.0), (0.0, 30.0), BackgroundRepeat::RepeatX, (6.0, 4.0)).unwrap();
        assert_eq!(sampling, Sampling::X);
        assert_eq!((rect.y, rect.height), (50.0, 11.0));
        assert_eq!((uv[1], uv[3]), (0.0, 1.0));
    }

    /// A very large offset keeps the phase small, and a tall box of tiny tiles keeps its UV span finite.
    #[test]
    fn large_offsets_and_tall_boxes_stay_finite() {
        let tall = Rect::new(0.0, 0.0, 100.0, 50_000.0);
        let (_, uv, _) =
            quad(tall, &size(2.0, 2.0), (0.0, 0.0), (1.0e7 + 0.25, 1.0e7 + 0.5), BackgroundRepeat::Repeat, (2.0, 2.0))
                .unwrap();
        assert!(uv.iter().all(|n| n.is_finite()), "{uv:?}");
        assert!((uv[3] - uv[1] - 25_000.0).abs() < 1.0, "{uv:?}");
        assert!((0.0..1.0).contains(&uv[0]) && (0.0..1.0).contains(&uv[1]), "{uv:?}");
    }

    /// A far piece of a tall repeat keeps its phase and loses its whole tiles; a clamped axis is untouched.
    #[test]
    fn rebase_takes_whole_tiles_off_the_wrapping_axes_only() {
        let far = [0.25, 24_999.75, 3.25, 25_010.5];
        let both = rebase(far, Sampling::Both);
        assert_eq!(both, [0.25, 0.75, 3.25, 11.5]);
        assert_eq!(rebase(far, Sampling::X), [0.25, 24_999.75, 3.25, 25_010.5], "y is clamped: its UVs are the image's");
        assert_eq!(rebase(far, Sampling::Y), [0.25, 0.75, 3.25, 11.5]);
        assert_eq!(rebase(far, Sampling::Clamp), far);
        let flipped = rebase([5.5, 0.0, 2.5, 1.0], Sampling::X);
        assert_eq!(flipped, [3.5, 0.0, 0.5, 1.0], "the smaller end sets the whole tiles");
    }
}
