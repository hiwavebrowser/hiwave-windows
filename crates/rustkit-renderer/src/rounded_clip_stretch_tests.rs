//! A rounded clip under a tall stretch (RENDER-STRETCH-MEM).
//!
//! A quad under a rounded clip is cut into one piece per screen row across
//! the clip's corner bands (`clip_quad_to_rounded`). The bands are in screen
//! space, so under `scaleY(1000)` a 25px corner is 25,000 rows, almost all
//! of them past the target. Seed 269 of #1869's culling fuzz put an inset
//! shadow (whose cells are drawn under the shadow box's own rounded clip)
//! under three nested stretches, about 45,000x in y. The renderer grew to
//! 45 GB in 8 s and was killed. A page with the same transforms would take
//! the app down. Only the target's rows are cut now. A row the target can
//! show is cut exactly as before (`windowed_rows_are_the_rows_the_target_shows`
//! in lib.rs), so the frame does not change.
//!
//! Run by the renderer suite (`cargo test -p rustkit-renderer --lib`). The
//! GPU tests skip, loudly, where no adapter exists.

use super::*;
use std::time::{Duration, Instant};

const VIEW_W: u32 = 1024;
const VIEW_H: u32 = 768;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

struct Gpu {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
}

fn gpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..Default::default()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("rounded clip stretch test device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))
    .ok()?;
    Some(Gpu { device: Arc::new(device), queue: Arc::new(queue) })
}

/// Draw `list` once on a fresh renderer: the frame (BGRA) and its stats.
fn draw(gpu: &Gpu, list: &[DisplayCommand]) -> (Vec<u8>, FrameStats) {
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(VIEW_W, VIEW_H);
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

fn stretch(sx: f32, sy: f32, tx: f32, ty: f32, origin: (f32, f32)) -> DisplayCommand {
    DisplayCommand::PushTransform { matrix: [sx, 0.0, 0.0, sy, tx, ty], origin }
}

fn white_page() -> DisplayCommand {
    DisplayCommand::SolidColor(Color::new(255, 255, 255, 1.0), Rect::new(0.0, 0.0, VIEW_W as f32, VIEW_H as f32))
}

#[test]
fn a_rounded_clip_under_scale_y_1000_is_cut_only_on_the_rows_the_target_has() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    // `overflow: hidden; border-radius: 20px` on a 400x100 box under
    // scaleY(1000): on screen a 400 x 100,000 box whose corners are
    // 20 x 20,000 ellipses. The target shows the top 768 rows of it.
    let rect = Rect::new(100.0, 0.0, 400.0, 100.0);
    let list = vec![
        white_page(),
        stretch(1.0, 1000.0, 0.0, 0.0, (0.0, 0.0)),
        DisplayCommand::PushClipRounded { rect, radius: rustkit_layout::BorderRadius::uniform(20.0) },
        DisplayCommand::SolidColor(Color::new(200, 0, 0, 1.0), rect),
        DisplayCommand::PopClip,
        DisplayCommand::PopTransform,
    ];
    let (frame, stats) = draw(&gpu, &list);
    // At most three pieces per target row (two antialiased ends and the
    // span), plus the page. Every row of both corner bands was 120k quads.
    assert!(
        stats.quads <= 3 * VIEW_H as u64 + 8,
        "{} quads for a {VIEW_H}-row target: rows past the target were cut",
        stats.quads
    );
    // The corner is the same curve: on these rows its edge is 5-20px in
    // from the box's left side (x = 100), so x = 105 is outside it.
    assert_eq!(rgb_at(&frame, 300, 10), [200, 0, 0], "the box is painted");
    assert_eq!(rgb_at(&frame, 105, 10), [255, 255, 255], "outside the corner's curve");
    assert_eq!(rgb_at(&frame, 105, 700), [255, 255, 255], "outside the corner's curve");
    assert_eq!(rgb_at(&frame, 600, 10), [255, 255, 255], "right of the box");
}

#[test]
fn fuzz_seed_269_inset_shadow_under_a_45000x_stretch_draws_within_budget() {
    let Some(gpu) = gpu() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    // Seed 269 of #1869's culling fuzz, reduced by bisection to this one
    // command under its three transforms (two stacking contexts dropped:
    // they do not change the cost). y is stretched 1.4992 x 1000 x 30.
    let radius = rustkit_layout::BorderRadius::uniform(1.1961055);
    let list = vec![
        white_page(),
        stretch(1.4992288, 1.4992288, 4.6164856, -71.57898, (341.0, 1008.9719)),
        stretch(0.40955007, 1000.0, -125.94777, 225.08795, (964.0, 1136.0)),
        stretch(0.4754399, 30.0, 294.2824, 291.0468, (175.28339, 1232.0)),
        DisplayCommand::BoxShadow {
            offset_x: 0.67153454,
            offset_y: -6.201786,
            blur_radius: 11.392761,
            spread_radius: 3.6537313,
            color: Color::new(22, 250, 7, 1.0),
            rect: Rect::new(703.8939, 2111.0, 121.0, 86.0),
            border_radius: radius,
            inset: true,
        },
        DisplayCommand::PopTransform,
        DisplayCommand::PopTransform,
        DisplayCommand::PopTransform,
    ];
    let started = Instant::now();
    let (_, stats) = draw(&gpu, &list);
    let took = started.elapsed();
    eprintln!("seed 269 shadow: {} quads in {took:?}", stats.quads);
    // The shadow's mesh has at most 64 columns (`shadow_blur::MAX_KNOTS`).
    // Each column is cut into at most three pieces per target row.
    assert!(
        stats.quads <= 3 * 65 * VIEW_H as u64,
        "{} quads: the shadow's rows past the target were cut",
        stats.quads
    );
    assert!(took < Duration::from_secs(20), "the frame took {took:?}");
}
