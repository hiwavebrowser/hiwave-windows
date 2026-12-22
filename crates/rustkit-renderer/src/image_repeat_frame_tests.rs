//! Repeating backgrounds and masks drawn as one wrapped quad (IMAGE-REPEAT).
//!
//! A `background-repeat: repeat` image used to become one quad per tile (a 2x2 image over 720x480 was
//! 86,400 quads, 345,600 vertices, 11.7 ms of CPU to prepare). It is one quad now, with a wrapping sampler.
//! These tests draw whole frames and read them back: the quad count is a counter (wall-clock is not asserted),
//! and the pixels are held to a CPU model of the tiling, so a change of the placement or of the sampler shows.
//!
//! Run by the renderer suite (`cargo test -p rustkit-renderer --lib`). The GPU tests skip, loudly, where no
//! adapter exists.

use super::*;

const VIEW_W: u32 = 360;
const VIEW_H: u32 = 240;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
const WHITE: [u8; 3] = [255, 255, 255];

struct Gpu {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
}

fn gpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: wgpu::Backends::all(), ..Default::default() });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("image repeat test device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))
    .ok()?;
    Some(Gpu { device: Arc::new(device), queue: Arc::new(queue) })
}

/// A `w` x `h` opaque image whose every texel differs.
fn image(w: u32, h: u32) -> Vec<u8> {
    (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [(30 + x * 37) as u8, (20 + y * 61) as u8, ((x * y * 17 + 90) % 256) as u8, 255]
        })
        .collect()
}

/// Draw `list` on a fresh renderer after `setup` uploaded the images: the frame (BGRA) and its stats.
fn draw(gpu: &Gpu, setup: impl FnOnce(&mut Renderer), list: &[DisplayCommand]) -> (Vec<u8>, FrameStats) {
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
    setup(&mut r);
    let (texture, view) = screenshot::create_offscreen_target(&gpu.device, VIEW_W, VIEW_H, FORMAT);
    r.execute(list, &view).expect("execute");
    let stats = r.last_frame_stats();
    let readback = screenshot::GpuReadbackBuffer::new(&gpu.device, VIEW_W, VIEW_H);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    readback.copy_from_texture(&mut encoder, &texture);
    gpu.queue.submit(std::iter::once(encoder.finish()));
    (readback.read_data_sync(&gpu.device).expect("readback"), stats)
}

fn rgb_at(frame: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * VIEW_W + x) * 4) as usize;
    [frame[i + 2], frame[i + 1], frame[i]]
}

fn page() -> DisplayCommand {
    DisplayCommand::SolidColor(Color::new(255, 255, 255, 1.0), Rect::new(0.0, 0.0, VIEW_W as f32, VIEW_H as f32))
}

fn texel(img: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * w + x) * 4) as usize;
    [img[i], img[i + 1], img[i + 2]]
}

fn background(rect: Rect, size: BackgroundSize, position: (f32, f32), offset: (f32, f32), repeat: BackgroundRepeat) -> DisplayCommand {
    DisplayCommand::BackgroundImage { url: "tile.png".into(), rect, size, position, offset, repeat }
}

fn px(width: f32, height: f32) -> BackgroundSize {
    BackgroundSize::Explicit { width: Some(width), height: Some(height) }
}

/// The counter this change exists for: a repeating background is one quad however many tiles it has.
#[test]
fn a_repeating_background_is_one_quad_not_one_per_tile() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let tile = image(2, 2);
    let area = Rect::new(0.0, 0.0, VIEW_W as f32, VIEW_H as f32);
    for (name, repeat, expected_tiles) in [
        ("repeat", BackgroundRepeat::Repeat, 180 * 120),
        ("repeat-x", BackgroundRepeat::RepeatX, 180),
        ("repeat-y", BackgroundRepeat::RepeatY, 120),
        ("round", BackgroundRepeat::Round, 180 * 120),
    ] {
        let list = vec![page(), background(area, BackgroundSize::Auto, (0.0, 0.0), (0.0, 0.0), repeat)];
        let (_, stats) = draw(&gpu, |r| r.upload_image("tile.png", 2, 2, &tile).unwrap(), &list);
        eprintln!("{name}: {} quads, {} draws, {} bytes uploaded for {expected_tiles} tiles", stats.quads, stats.draws, stats.bytes_uploaded);
        assert!(stats.quads <= 2, "{name}: the page and one background quad, not {} (one per tile was {expected_tiles})", stats.quads);
        assert!(stats.draws <= 3, "{name}: {} draws", stats.draws);
    }
    // The control: `space` has gaps, so it still places each tile, and the counter sees that. Without this the
    // assertions above would pass for a counter that counted nothing.
    let list = vec![page(), background(area, BackgroundSize::Auto, (0.0, 0.0), (0.0, 0.0), BackgroundRepeat::Space)];
    let (_, stats) = draw(&gpu, |r| r.upload_image("tile.png", 2, 2, &tile).unwrap(), &list);
    eprintln!("space (control): {} quads, {} draws, {} bytes uploaded", stats.quads, stats.draws, stats.bytes_uploaded);
    assert!(stats.quads > 10_000, "the counter must see a per-tile frame: {} quads", stats.quads);
}

/// At natural size and whole-pixel offsets no filtering shows: every pixel is the texel the CSS tiling puts
/// there, exactly. Positions that start a tile left of, inside and right of the box, in both axes.
#[test]
fn repeat_places_every_pixel_where_the_tiling_puts_it() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let (w, h) = (6u32, 4u32);
    let tile = image(w, h);
    let rect = Rect::new(20.0, 30.0, 120.0, 80.0);
    for (repeat, offset) in [
        (BackgroundRepeat::Repeat, (0.0, 0.0)),
        (BackgroundRepeat::Repeat, (10.0, 7.0)),
        (BackgroundRepeat::Repeat, (-3.0, -2.0)),
        (BackgroundRepeat::Repeat, (500.0, -999.0)),
        (BackgroundRepeat::RepeatX, (4.0, 30.0)),
        (BackgroundRepeat::RepeatY, (20.0, 5.0)),
        (BackgroundRepeat::NoRepeat, (9.0, 11.0)),
    ] {
        let list = vec![page(), background(rect, BackgroundSize::Auto, (0.0, 0.0), offset, repeat)];
        let (frame, _) = draw(&gpu, |r| r.upload_image("tile.png", w, h, &tile).unwrap(), &list);
        for y in 0..VIEW_H {
            for x in 0..VIEW_W {
                let inside = (x as f32) >= rect.x && (x as f32) < rect.x + rect.width && (y as f32) >= rect.y && (y as f32) < rect.y + rect.height;
                let (lx, ly) = (x as f32 - rect.x - offset.0, y as f32 - rect.y - offset.1);
                let (tx, ty) = (lx.rem_euclid(w as f32) as u32, ly.rem_euclid(h as f32) as u32);
                let paints = inside
                    && match repeat {
                        BackgroundRepeat::Repeat => true,
                        BackgroundRepeat::RepeatX => ly >= 0.0 && ly < h as f32,
                        BackgroundRepeat::RepeatY => lx >= 0.0 && lx < w as f32,
                        _ => lx >= 0.0 && lx < w as f32 && ly >= 0.0 && ly < h as f32,
                    };
                let want = if paints { texel(&tile, w, tx, ty) } else { WHITE };
                assert_eq!(rgb_at(&frame, x, y), want, "{repeat:?} offset {offset:?} at ({x}, {y})");
            }
        }
    }
}

/// A clip cuts the one wrapped quad exactly as it cut the tiles: nothing outside, the same pixels inside.
#[test]
fn a_clip_cuts_a_repeating_background_where_it_cut_the_tiles() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let (w, h) = (6u32, 4u32);
    let tile = image(w, h);
    let rect = Rect::new(20.0, 30.0, 200.0, 120.0);
    let clip = Rect::new(47.0, 41.0, 83.0, 55.0);
    let offset = (3.0, 1.0);
    let list = vec![
        page(),
        DisplayCommand::PushClip(clip),
        background(rect, BackgroundSize::Auto, (0.0, 0.0), offset, BackgroundRepeat::Repeat),
        DisplayCommand::PopClip,
    ];
    let (frame, _) = draw(&gpu, |r| r.upload_image("tile.png", w, h, &tile).unwrap(), &list);
    for y in 0..VIEW_H {
        for x in 0..VIEW_W {
            let inside = (x as f32) >= clip.x && (x as f32) < clip.x + clip.width && (y as f32) >= clip.y && (y as f32) < clip.y + clip.height;
            let (lx, ly) = (x as f32 - rect.x - offset.0, y as f32 - rect.y - offset.1);
            let want = if inside { texel(&tile, w, lx.rem_euclid(w as f32) as u32, ly.rem_euclid(h as f32) as u32) } else { WHITE };
            assert_eq!(rgb_at(&frame, x, y), want, "at ({x}, {y})");
        }
    }
}

/// A mask is tiled the same way: a binary alpha mask repeated paints the colour exactly where its tiles are opaque.
#[test]
fn a_repeating_mask_paints_through_the_tiles_it_covers() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let (w, h) = (4u32, 4u32);
    let alpha: Vec<u8> = (0..w * h).flat_map(|i| [0, 0, 0, if (i % w + i / w) % 2 == 0 { 255 } else { 0 }]).collect();
    let rect = Rect::new(16.0, 8.0, 100.0, 60.0);
    let offset = (1.0, 2.0);
    let color = Color::new(10, 120, 200, 1.0);
    let list = vec![
        page(),
        DisplayCommand::MaskedColor {
            color,
            url: "mask.png".into(),
            rect,
            size: BackgroundSize::Auto,
            position: (0.0, 0.0),
            offset,
            repeat: BackgroundRepeat::Repeat,
        },
    ];
    let (frame, stats) = draw(&gpu, |r| r.upload_mask_image("mask.png", w, h, &alpha).unwrap(), &list);
    assert!(stats.quads <= 2, "{} quads", stats.quads);
    for y in 0..VIEW_H {
        for x in 0..VIEW_W {
            let inside = (x as f32) >= rect.x && (x as f32) < rect.x + rect.width && (y as f32) >= rect.y && (y as f32) < rect.y + rect.height;
            let (lx, ly) = (x as f32 - rect.x - offset.0, y as f32 - rect.y - offset.1);
            let (tx, ty) = (lx.rem_euclid(w as f32) as u32, ly.rem_euclid(h as f32) as u32);
            let covered = inside && (tx + ty) % 2 == 0;
            let want = if covered { [10, 120, 200] } else { WHITE };
            assert_eq!(rgb_at(&frame, x, y), want, "at ({x}, {y})");
        }
    }
}

/// The CPU model of a wrapped bilinear sample of `img` at tile coordinates (`u`, `v`) in tile units.
fn wrapped_bilinear(img: &[u8], w: u32, h: u32, u: f32, v: f32) -> [f32; 3] {
    let (fx, fy) = (u * w as f32 - 0.5, v * h as f32 - 0.5);
    let (x0, y0) = (fx.floor(), fy.floor());
    let (ax, ay) = (fx - x0, fy - y0);
    let at = |x: f32, y: f32| texel(img, w, (x as i64).rem_euclid(w as i64) as u32, (y as i64).rem_euclid(h as i64) as u32);
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        let top = at(x0, y0)[k] as f32 * (1.0 - ax) + at(x0 + 1.0, y0)[k] as f32 * ax;
        let bottom = at(x0, y0 + 1.0)[k] as f32 * (1.0 - ax) + at(x0 + 1.0, y0 + 1.0)[k] as f32 * ax;
        *o = top * (1.0 - ay) + bottom * ay;
    }
    out
}

/// Scaled tiles, fractional positions and `round` (a whole number of rescaled tiles, positioned like any
/// repeating tile): every pixel within a rounding step of a wrapped bilinear sample of the tiling.
#[test]
fn scaled_and_rounded_tiles_match_a_wrapped_bilinear_model() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let (w, h) = (6u32, 4u32);
    let tile = image(w, h);
    let rect = Rect::new(20.0, 30.0, 120.0, 80.0);
    for (repeat, size, position, offset) in [
        (BackgroundRepeat::Repeat, (9.0f32, 6.0f32), (0.0f32, 0.0f32), (0.0f32, 0.0f32)),
        (BackgroundRepeat::Repeat, (9.0, 6.0), (0.0, 0.0), (3.0, 2.0)),
        (BackgroundRepeat::Repeat, (13.0, 7.0), (0.5, 0.5), (0.0, 0.0)),
        (BackgroundRepeat::Round, (17.0, 11.0), (0.0, 0.0), (0.0, 0.0)),
        (BackgroundRepeat::Round, (17.0, 11.0), (0.0, 0.0), (5.0, 3.0)),
        (BackgroundRepeat::Round, (50.0, 30.0), (0.5, 0.5), (0.0, 0.0)),
    ] {
        let list = vec![page(), background(rect, px(size.0, size.1), position, offset, repeat)];
        let (frame, _) = draw(&gpu, |r| r.upload_image("tile.png", w, h, &tile).unwrap(), &list);
        // The tile the model uses: `round` rescales it to a whole count.
        let (tw, th) = if repeat == BackgroundRepeat::Round {
            (rect.width / (rect.width / size.0).round().max(1.0), rect.height / (rect.height / size.1).round().max(1.0))
        } else {
            size
        };
        let (sx, sy) = ((rect.width - tw) * position.0 + offset.0, (rect.height - th) * position.1 + offset.1);
        let mut worst = 0.0f32;
        for y in rect.y as u32..(rect.y + rect.height) as u32 {
            for x in rect.x as u32..(rect.x + rect.width) as u32 {
                let (lx, ly) = (x as f32 + 0.5 - rect.x - sx, y as f32 + 0.5 - rect.y - sy);
                let want = wrapped_bilinear(&tile, w, h, (lx / tw).rem_euclid(1.0), (ly / th).rem_euclid(1.0));
                let got = rgb_at(&frame, x, y);
                for k in 0..3 {
                    worst = worst.max((got[k] as f32 - want[k]).abs());
                }
            }
        }
        eprintln!("{repeat:?} size {size:?} position {position:?} offset {offset:?}: worst channel error {worst:.2}");
        assert!(worst <= 3.0, "{repeat:?} size {size:?} position {position:?} offset {offset:?}: error {worst}");
    }
}

/// `space` keeps its per-tile placement (gaps cannot be one wrapped quad) and a single image still clamps.
#[test]
fn space_and_no_repeat_keep_their_placement() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let (w, h) = (6u32, 4u32);
    let tile = image(w, h);
    let rect = Rect::new(20.0, 30.0, 100.0, 40.0);
    let list = vec![page(), background(rect, BackgroundSize::Auto, (0.0, 0.0), (0.0, 0.0), BackgroundRepeat::Space)];
    let (frame, _) = draw(&gpu, |r| r.upload_image("tile.png", w, h, &tile).unwrap(), &list);
    // 100 / 6 = 16 tiles with 4/15 px of gap between them: the first and last tile touch the box's edges.
    assert_eq!(rgb_at(&frame, 20, 30), texel(&tile, w, 0, 0));
    assert_eq!(rgb_at(&frame, 119, 30), texel(&tile, w, 5, 0));
}

/// A 2 px tile over a 50,000 px box has texture coordinates up to 25,000. The far end of the box, the part of
/// it a long page shows after a long scroll, must still land on the right texel: no drift from the f32
/// coordinates (a texel is 1/2 there, a coordinate at 25,000 resolves to about 0.002).
#[test]
fn the_far_end_of_a_tall_repeat_still_lands_on_its_texels() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let tile = image(2, 2);
    // The box starts 49,900 px above the target, so rows 0..240 of the target show its rows 49,900..50,140... which
    // the box does not have: it ends at 50,000, i.e. at target row 100. Rows 0..100 are what is checked.
    let rect = Rect::new(0.0, -49_900.0, VIEW_W as f32, 50_000.0);
    let list = vec![page(), background(rect, BackgroundSize::Auto, (0.0, 0.0), (0.0, 0.0), BackgroundRepeat::Repeat)];
    let (frame, _) = draw(&gpu, |r| r.upload_image("tile.png", 2, 2, &tile).unwrap(), &list);
    for y in 0..100u32 {
        for x in 0..VIEW_W {
            let ly = (y as i64 + 49_900) as u32;
            assert_eq!(rgb_at(&frame, x, y), texel(&tile, 2, x % 2, ly % 2), "at ({x}, {y})");
        }
    }
    assert_eq!(rgb_at(&frame, 0, 100), WHITE, "below the box");
}
