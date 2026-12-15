//! SCROLL-LAG-2 A2b: a gradient is baked once into a texture and drawn as a textured quad in
//! the image batch, in its place in the list (docs/diagnostics/2026-12-11/GRADIENT_DRAW_PATH.md,
//! #1872). The old per-cell quad emitter stays under `cfg(test)` as the parity oracle
//! (`Renderer::gradient_quads`): every case is drawn both ways and compared.
//!
//! Run by `cargo test -p rustkit-renderer --lib gradient_bake`. Each test skips, loudly, where no
//! wgpu adapter exists.

use super::*;
use rustkit_css::{ColorStop, GradientDirection, RadialShape, RadialSize, StopPosition};
use rustkit_layout::BorderRadius;

const W: u32 = 400;
const H: u32 = 300;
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
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None)).ok()?;
    Some(Gpu { device: Arc::new(device), queue: Arc::new(queue) })
}

macro_rules! gpu_or_skip {
    () => {
        match gpu() {
            Some(g) => g,
            None => {
                eprintln!("SKIPPED: no wgpu adapter");
                return;
            }
        }
    };
}

fn renderer(gpu: &Gpu, quads: bool) -> Renderer {
    let mut r = Renderer::new(gpu.device.clone(), gpu.queue.clone(), FORMAT).expect("renderer");
    r.set_viewport_size(W, H);
    r.gradient_quads = quads;
    let px: Vec<u8> = [30u8, 120, 200, 255].repeat(16 * 16);
    r.upload_image("a.png", 16, 16, &px).unwrap();
    r
}

/// The frame's pixels (BGRA).
fn draw(gpu: &Gpu, r: &mut Renderer, list: &[DisplayCommand], scroll: (f32, f32)) -> Vec<u8> {
    let (texture, view) = screenshot::create_offscreen_target(&gpu.device, W, H, FORMAT);
    r.set_scroll_offset(scroll);
    r.execute(list, &view).expect("execute");
    r.set_scroll_offset((0.0, 0.0));
    let readback = screenshot::GpuReadbackBuffer::new(&gpu.device, W, H);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    readback.copy_from_texture(&mut encoder, &texture);
    gpu.queue.submit(std::iter::once(encoder.finish()));
    readback.read_data_sync(&gpu.device).expect("readback")
}

/// The old per-cell quads' frame: the oracle.
fn reference(gpu: &Gpu, list: &[DisplayCommand], scroll: (f32, f32)) -> Vec<u8> {
    let mut r = renderer(gpu, true);
    draw(gpu, &mut r, list, scroll)
}

/// Windows: levels of per-channel slack on top of every bar below. Upstream's bake-vs-quads checks are
/// bit-exact because Metal rounds the same way for both paths; hardware rasterisers differ by vendor
/// (found on an RTX 4090: the bake is 1 level off the quads on ~5,000 px a case, 2 on `linear 0 fraction`).
fn gpu_slack() -> u8 {
    if cfg!(windows) { 1 } else { 0 }
}

/// (pixels whose channels differ past the slack, largest such difference).
fn diff(a: &[u8], b: &[u8]) -> (usize, u8) {
    assert_eq!(a.len(), b.len());
    let mut n = 0;
    let mut most = 0u8;
    for (p, q) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let d = p.iter().zip(q).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        if d > gpu_slack() {
            n += 1;
            most = most.max(d);
        }
    }
    (n, most)
}

/// Pixels whose largest channel difference is past `bar`.
fn past(a: &[u8], b: &[u8], bar: u8) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > bar + gpu_slack()))
        .count()
}

fn ink(px: &[u8]) -> usize {
    px.chunks_exact(4).filter(|p| p[3] != 0 && (p[0], p[1], p[2]) != (0, 0, 0)).count()
}

fn c(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::new(r, g, b, a)
}

fn two(a: Color, b: Color) -> Vec<ColorStop> {
    vec![ColorStop::new(a, None), ColorStop::new(b, None)]
}

fn opaque() -> Vec<ColorStop> {
    vec![
        ColorStop::new(c(200, 30, 40, 1.0), None),
        ColorStop::new(c(250, 210, 60, 1.0), Some(0.4)),
        ColorStop::new(c(20, 60, 190, 1.0), None),
    ]
}

fn translucent() -> Vec<ColorStop> {
    two(c(200, 30, 40, 0.35), c(20, 60, 190, 0.8))
}

fn lin(rect: Rect, angle: f32, stops: Vec<ColorStop>, repeating: bool, radius: f32) -> DisplayCommand {
    DisplayCommand::LinearGradient {
        rect,
        direction: GradientDirection::Angle(angle),
        stops,
        repeating,
        border_radius: BorderRadius::uniform(radius),
    }
}

fn radial(rect: Rect, shape: RadialShape, size: RadialSize, stops: Vec<ColorStop>, repeating: bool, radius: f32) -> DisplayCommand {
    DisplayCommand::RadialGradient {
        rect,
        shape,
        size,
        center: (0.25, 0.5),
        stops,
        repeating,
        border_radius: BorderRadius::uniform(radius),
    }
}

fn conic(rect: Rect, stops: Vec<ColorStop>, repeating: bool) -> DisplayCommand {
    DisplayCommand::ConicGradient {
        rect,
        from_angle: 30.0,
        center: (0.5, 0.5),
        stops,
        repeating,
        border_radius: BorderRadius::default(),
    }
}

fn fill(x: f32, y: f32, w: f32, h: f32, color: Color) -> DisplayCommand {
    DisplayCommand::SolidColor(color, Rect::new(x, y, w, h))
}

fn text(s: &str, x: f32, y: f32, color: Color) -> DisplayCommand {
    DisplayCommand::Text {
        text: s.to_string(),
        x,
        y,
        color,
        font_size: 14.0,
        font_family: "sans-serif".to_string(),
        font_weight: 400,
        font_style: 0,
        advances: Some(vec![7.0; s.chars().count()]),
        ascent: Some(13.0),
        run: None,
        faces: None,
        undilated: false,
    }
}

fn image(x: f32, y: f32, w: f32, h: f32) -> DisplayCommand {
    let r = Rect::new(x, y, w, h);
    DisplayCommand::Image {
        url: "a.png".to_string(),
        src_rect: None,
        dest_rect: r,
        object_fit: ObjectFit::Fill,
        content_box: r,
        object_position: (0.5, 0.5),
        object_position_offset: (0.0, 0.0),
        opacity: 1.0,
        current_color: Color::new(0, 0, 0, 1.0),
    }
}

/// One of each kind: the CPU's 1-D strip paths (0 and 90 degrees), its cell path (diagonal,
/// rounded, radial, conic), small and past 100k px.
fn kinds() -> Vec<(&'static str, DisplayCommand)> {
    vec![
        ("linear 90 strips", lin(Rect::new(10.0, 10.0, 380.0, 60.0), 90.0, opaque(), false, 0.0)),
        ("linear 180 strips", lin(Rect::new(10.0, 10.0, 120.0, 280.0), 180.0, opaque(), false, 0.0)),
        ("linear 135 cells", lin(Rect::new(10.0, 10.0, 300.0, 200.0), 135.0, opaque(), false, 0.0)),
        ("linear rounded", lin(Rect::new(10.0, 10.0, 200.0, 100.0), 90.0, opaque(), false, 16.0)),
        ("linear big", lin(Rect::new(0.0, 0.0, 400.0, 300.0), 135.0, opaque(), false, 0.0)),
        ("radial", radial(Rect::new(20.0, 20.0, 240.0, 160.0), RadialShape::Ellipse, RadialSize::FarthestCorner, opaque(), false, 0.0)),
        ("conic", conic(Rect::new(20.0, 20.0, 200.0, 200.0), opaque(), false)),
    ]
}

// ---- 1. One quad per piece, not one per cell ----

#[test]
fn gradient_bake_each_kind_draws_as_one_textured_quad() {
    let gpu = gpu_or_skip!();
    for (name, cmd) in kinds() {
        let mut r = renderer(&gpu, false);
        draw(&gpu, &mut r, std::slice::from_ref(&cmd), (0.0, 0.0));
        let stats = r.last_frame_stats();
        assert_eq!(stats.quads, 1, "{name}: one textured quad, unclipped (develop drew one per cell)");
        assert!(stats.draws >= 1, "{name}: the quad is issued as a draw");
        assert_eq!(stats.gradient_bakes, 1, "{name}: baked once");
    }
}

// ---- 2. Every route draws it (failure modes 1 and 2) ----

#[test]
fn gradient_bake_every_route_draws_the_gradient_as_the_quads_did() {
    let gpu = gpu_or_skip!();
    let g = lin(Rect::new(40.0, 40.0, 300.0, 200.0), 135.0, opaque(), false, 0.0);
    let ident: [f32; 20] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
    ];
    let routes: Vec<(&str, Vec<DisplayCommand>)> = vec![
        ("top level", vec![g.clone()]),
        ("opacity layer", vec![DisplayCommand::PushOpacity(0.6), g.clone(), DisplayCommand::PopOpacity]),
        ("filter layer", vec![DisplayCommand::PushFilter(ident), g.clone(), DisplayCommand::PopFilter]),
        (
            "clip mask",
            vec![
                DisplayCommand::PushClipPath {
                    rect: Rect::new(40.0, 40.0, 300.0, 200.0),
                    contours: vec![vec![(40.0, 40.0), (340.0, 40.0), (190.0, 240.0)]],
                    even_odd: false,
                },
                g.clone(),
                DisplayCommand::PopClip,
            ],
        ),
        (
            "transform",
            vec![
                DisplayCommand::PushTransform { matrix: [1.0, 0.0, 0.0, 1.0, 12.0, -7.0], origin: (0.0, 0.0) },
                g.clone(),
                DisplayCommand::PopTransform,
            ],
        ),
        (
            "backdrop-filter page",
            vec![
                fill(0.0, 0.0, 400.0, 300.0, c(240, 240, 240, 1.0)),
                g.clone(),
                DisplayCommand::BackdropFilter {
                    rect: Rect::new(300.0, 200.0, 60.0, 60.0),
                    border_radius: BorderRadius::default(),
                    steps: vec![rustkit_layout::FilterStep::Blur(4.0)],
                    own_groups: 0,
                },
                lin(Rect::new(0.0, 250.0, 200.0, 40.0), 90.0, opaque(), false, 0.0),
            ],
        ),
    ];
    for (name, list) in routes {
        let want = reference(&gpu, &list, (0.0, 0.0));
        let mut r = renderer(&gpu, false);
        let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
        assert!(ink(&got) > 10_000, "{name}: the gradient's pixels are drawn ({} inked)", ink(&got));
        let (n, most) = diff(&want, &got);
        assert!(most <= 1, "{name}: {n} pixels differ, by up to {most}");
        assert!(r.last_frame_stats().gradient_bakes >= 1, "{name}: drawn through the bake");
    }
}

// ---- 3. Z-order: in its place in the list (failure mode 3) ----

#[test]
fn gradient_bake_paints_in_list_order_under_and_over_its_neighbours() {
    let gpu = gpu_or_skip!();
    let list = vec![
        fill(0.0, 0.0, 400.0, 300.0, c(255, 255, 255, 1.0)),
        text("earlier text under the gradient", 30.0, 60.0, c(0, 0, 0, 1.0)),
        image(50.0, 50.0, 80.0, 80.0),
        lin(Rect::new(20.0, 20.0, 300.0, 200.0), 135.0, opaque(), false, 0.0),
        fill(60.0, 60.0, 40.0, 40.0, c(10, 200, 10, 1.0)),
        image(150.0, 100.0, 60.0, 60.0),
        text("later text over it", 40.0, 180.0, c(255, 255, 255, 1.0)),
        fill(250.0, 150.0, 30.0, 30.0, c(10, 10, 200, 0.5)),
    ];
    let want = reference(&gpu, &list, (0.0, 0.0));
    let mut r = renderer(&gpu, false);
    let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
    let (n, most) = diff(&want, &got);
    assert!(n == 0, "{n} pixels differ from the quads' frame, by up to {most}");
    assert_eq!(r.last_frame_stats().gradient_bakes, 1);
}

// ---- 4. The bake does not depend on the scroll offset; long thin gradients tile ----

#[test]
fn gradient_bake_once_at_every_scroll_offset() {
    let gpu = gpu_or_skip!();
    let list = vec![
        lin(Rect::new(0.0, 100.0, 400.0, 900.0), 135.0, opaque(), false, 0.0),
        lin(Rect::new(20.0, 50.0, 300.0, 1400.0), 180.0, opaque(), false, 0.0),
    ];
    let mut r = renderer(&gpu, false);
    let mut bakes = 0;
    for y in [0.0, 37.0, 120.0, 450.0, 800.0] {
        let got = draw(&gpu, &mut r, &list, (0.0, y));
        bakes += r.last_frame_stats().gradient_bakes;
        let want = reference(&gpu, &list, (0.0, y));
        let (n, most) = diff(&want, &got);
        assert!(n == 0, "scroll {y}: {n} pixels differ, by up to {most}");
    }
    assert_eq!(bakes, 2, "each gradient baked once, whatever the scroll offset");
    assert_eq!(r.gradient_cache_len(), 2);
}

#[test]
fn gradient_bake_tiles_a_long_thin_gradient_past_the_texture_limit() {
    let gpu = gpu_or_skip!();
    // 20000 x 10 diagonal: 200k px, 2 px cells, 10000 columns, past 8192 texels a side.
    // 20000 px wide strips: 20000 texels, also past it.
    let list = vec![
        lin(Rect::new(0.0, 10.0, 20000.0, 10.0), 100.0, opaque(), false, 0.0),
        lin(Rect::new(0.0, 40.0, 20000.0, 30.0), 90.0, opaque(), true, 0.0),
        lin(Rect::new(0.0, 80.0, 20000.0, 12.0), 90.0, opaque(), false, 4.0),
    ];
    let mut r = renderer(&gpu, false);
    for x in [0.0, 8000.0, 16300.0, 19700.0] {
        let got = draw(&gpu, &mut r, &list, (x, 0.0));
        let want = reference(&gpu, &list, (x, 0.0));
        let (n, most) = diff(&want, &got);
        assert!(n == 0, "scroll x {x}: {n} pixels differ, by up to {most}");
        assert!(ink(&got) > 0);
    }
    assert!(r.last_frame_stats().quads <= 9, "at most 3 tiles a gradient");
}

// ---- 5-6. Churn ----

#[test]
fn gradient_bake_an_animated_gradient_draws_fine_every_frame_and_never_evicts_a_static_one() {
    let gpu = gpu_or_skip!();
    let still = lin(Rect::new(0.0, 0.0, 400.0, 100.0), 135.0, opaque(), false, 0.0);
    let mut r = renderer(&gpu, false);
    for f in 0..100u32 {
        let v = (f * 2) as u8;
        let moving = radial(
            Rect::new(0.0, 120.0, 400.0, 180.0),
            RadialShape::Circle,
            RadialSize::FarthestSide,
            two(c(v, 40, 200 - v, 1.0), c(250, v, 60, 1.0)),
            false,
            0.0,
        );
        let list = vec![still.clone(), moving];
        let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
        if f % 25 == 3 {
            let want = reference(&gpu, &list, (0.0, 0.0));
            let (n, most) = diff(&want, &got);
            assert!(n == 0, "frame {f}: fine detail every frame; {n} pixels differ by up to {most}");
        }
    }
    assert!(r.gradient_cache_len() <= 3, "the animation stays out of the cache ({} entries)", r.gradient_cache_len());
    assert!(r.gradient_cached(&still), "the static gradient's entry survived 100 frames of churn");
}

#[test]
fn gradient_bake_a_live_resize_inserts_once_it_holds() {
    let gpu = gpu_or_skip!();
    let mut r = renderer(&gpu, false);
    let at = |w: f32| lin(Rect::new(0.0, 0.0, w, 200.0), 135.0, opaque(), false, 0.0);
    draw(&gpu, &mut r, &[at(300.0)], (0.0, 0.0));
    let before = r.gradient_inserts();
    assert_eq!(before, 1);
    for i in 1..=10 {
        let list = [at(300.0 + 7.0 * i as f32)];
        let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
        let (n, most) = diff(&reference(&gpu, &list, (0.0, 0.0)), &got);
        assert!(n == 0, "resize frame {i}: {n} pixels differ by up to {most}");
    }
    for _ in 0..3 {
        draw(&gpu, &mut r, &[at(370.0)], (0.0, 0.0));
    }
    assert_eq!(r.gradient_inserts() - before, 1, "one insert, for the size it settled at");
}

#[test]
fn gradient_bake_a_centred_gradient_resized_over_ten_frames_stays_fine_and_out_of_the_cache() {
    let gpu = gpu_or_skip!();
    let mut r = renderer(&gpu, false);
    // Five centred diagonals of about 90k texels each: past the frame budget together, so the
    // first frame draws one coarse. A centred box moves as it resizes, so its place is new on
    // every frame of the drag (#1882 R2).
    let at = |w: f32| -> Vec<DisplayCommand> {
        (0..5)
            .map(|k| lin(Rect::new((400.0 - w) / 2.0, k as f32 * 50.0, w, 270.0), 135.0 + k as f32, opaque(), false, 0.0))
            .collect()
    };
    draw(&gpu, &mut r, &at(300.0), (0.0, 0.0));
    let before = r.gradient_inserts();
    for i in 1..=10 {
        let list = at(300.0 + 7.0 * i as f32);
        let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
        assert_eq!(r.gradient_coarse_last_frame(), 0, "resize frame {i}: no low-detail bake past the first frame");
        let (n, most) = diff(&reference(&gpu, &list, (0.0, 0.0)), &got);
        assert!(n == 0, "resize frame {i}: {n} pixels differ by up to {most}");
    }
    assert_eq!(r.gradient_inserts() - before, 0, "nothing inserted while the size changes frame to frame");
    for _ in 0..3 {
        draw(&gpu, &mut r, &at(370.0), (0.0, 0.0));
    }
    assert!(r.gradient_inserts() - before <= 5, "one insert per gradient once the size holds ({})", r.gradient_inserts() - before);
}

#[test]
fn gradient_bake_a_percent_stop_moving_0_03_percent_on_4096_px_is_a_new_key() {
    let rect = Rect::new(0.0, 0.0, 4096.0, 40.0);
    let bar = |p: f32| {
        vec![
            ColorStop::new(c(50, 100, 200, 1.0), Some(p)),
            ColorStop::new(c(220, 220, 220, 1.0), Some(p)),
        ]
    };
    let spec = gradient_bake::Spec::Linear { direction: GradientDirection::Angle(90.0) };
    let a = gradient_bake::key(spec, rect, &bar(0.5), false, BorderRadius::default());
    let b = gradient_bake::key(spec, rect, &bar(0.5003), false, BorderRadius::default());
    assert_ne!(a, b, "the hard stop moved 1.2 px: a bake of the old edge must not be reused");
}

// ---- 7. Budget ----

#[test]
fn gradient_bake_first_bakes_share_a_frame_budget_and_settle_fine() {
    let gpu = gpu_or_skip!();
    // Twelve 400 x 300 diagonals (100k texels each, past the budget together).
    let list: Vec<DisplayCommand> = (0..12)
        .map(|i| {
            let stops = two(c(20 * i as u8, 60, 190, 1.0), c(250, 10 * i as u8, 60, 1.0));
            lin(Rect::new(0.0, 0.0, 400.0, 300.0), 100.0 + 5.0 * i as f32, stops, false, 0.0)
        })
        .collect();
    let mut r = renderer(&gpu, false);
    draw(&gpu, &mut r, &list, (0.0, 0.0));
    let first = r.last_frame_stats();
    assert!(first.gradient_bake_texels <= GRADIENT_BAKE_BUDGET_TEXELS + GRADIENT_COARSE_TEXELS * 12,
            "first frame: {} texels baked", first.gradient_bake_texels);
    assert!(first.gradient_bakes >= 1);
    assert!(first.gradient_bake_ns > 0, "bake time is reported");
    let mut frames = 1;
    while r.gradient_cache_len() < 12 {
        draw(&gpu, &mut r, &list, (0.0, 0.0));
        frames += 1;
        assert!(frames < 20, "the fine bakes finish within a few frames");
    }
    let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
    let (n, most) = diff(&reference(&gpu, &list, (0.0, 0.0)), &got);
    assert!(n == 0, "settled: {n} pixels differ by up to {most}");
    assert_eq!(r.last_frame_stats().gradient_bakes, 0, "all cached");
}

// ---- Parity matrix against the old quads ----

/// (name, command, largest channel difference allowed, pixels allowed past it).
///
/// - Whole-pixel origins, opaque stops: byte-identical.
/// - Translucent stops or rounded coverage: 1 LSB (an 8-bit straight-alpha texel against the quad's
///   f32 colour, both rounded at the blend).
/// - Fractional origins: 1 LSB, and one row or column whose cell edge moved: the old quads' edges
///   were snapped to the rasterizer's sub-pixel grid, the texel edges are not; judged against Chrome.
/// - Axis-aligned translucent strips at a fractional origin: not compared. The CPU strips are
///   `width + 0.5` long and overlap, so a pixel centre under two strips was blended twice; the
///   bake blends it once (the plan's parity table; judged against Chrome, never closer to the
///   double blend).
fn matrix() -> Vec<(String, DisplayCommand, u8, usize)> {
    let mut out = Vec::new();
    let rects = [("whole", Rect::new(13.0, 21.0, 301.0, 197.0)), ("fraction", Rect::new(13.25, 21.5, 300.6, 197.3))];
    for (where_, rect) in rects {
        let (exact, edge) = if where_ == "whole" { (0, 0) } else { (1, 302) };
        for angle in [0.0, 90.0, 135.0, 180.0] {
            out.push((format!("linear {angle} {where_}"), lin(rect, angle, opaque(), false, 0.0), exact, edge));
            let strips = angle != 135.0;
            if !(strips && where_ == "fraction") {
                out.push((format!("linear {angle} translucent {where_}"), lin(rect, angle, translucent(), false, 0.0), 1, edge));
            }
            out.push((format!("linear {angle} rounded {where_}"), lin(rect, angle, opaque(), false, 18.0), 1, edge));
        }
        let px_stops = vec![
            ColorStop { color: c(200, 30, 40, 1.0), position: Some(StopPosition::Pixels(0.0)) },
            ColorStop { color: c(20, 60, 190, 1.0), position: Some(StopPosition::Pixels(24.0)) },
        ];
        out.push((format!("repeating px {where_}"), lin(rect, 45.0, px_stops.clone(), true, 0.0), exact, edge));
        out.push((format!("repeating px strips {where_}"), lin(rect, 90.0, px_stops, true, 0.0), exact, edge));
        let pct = vec![
            ColorStop::new(c(200, 30, 40, 1.0), Some(0.0)),
            ColorStop::new(c(20, 60, 190, 1.0), Some(0.2)),
        ];
        out.push((format!("repeating % {where_}"), lin(rect, 60.0, pct.clone(), true, 0.0), exact, edge));
        for size in [RadialSize::ClosestSide, RadialSize::FarthestSide, RadialSize::ClosestCorner, RadialSize::FarthestCorner] {
            for shape in [RadialShape::Circle, RadialShape::Ellipse] {
                out.push((format!("radial {shape:?} {size:?} {where_}"), radial(rect, shape, size, opaque(), false, 0.0), exact, edge));
            }
        }
        out.push((format!("radial repeating {where_}"), radial(rect, RadialShape::Circle, RadialSize::FarthestSide, pct.clone(), true, 0.0), exact, edge));
        out.push((format!("radial rounded translucent {where_}"), radial(rect, RadialShape::Ellipse, RadialSize::FarthestSide, translucent(), false, 22.0), 1, edge));
        out.push((format!("conic {where_}"), conic(rect, opaque(), false), exact, edge));
        out.push((format!("conic repeating {where_}"), conic(rect, pct, true), exact, edge));
    }
    // Past 100k px: the CPU cells grow, the texel follows them.
    let big = Rect::new(0.0, 0.0, 400.0, 300.0);
    out.push(("linear 135 big".into(), lin(big, 135.0, opaque(), false, 0.0), 0, 0));
    out.push(("radial big".into(), radial(big, RadialShape::Ellipse, RadialSize::FarthestCorner, opaque(), false, 0.0), 0, 0));
    out.push(("conic big".into(), conic(big, opaque(), false), 0, 0));
    out
}

#[test]
fn gradient_bake_matches_the_quads_byte_for_byte_at_whole_pixels_and_within_1_lsb_elsewhere() {
    let gpu = gpu_or_skip!();
    let mut failed = Vec::new();
    for (name, cmd, bar, edge) in matrix() {
        let list = [fill(0.0, 0.0, 400.0, 300.0, c(255, 255, 255, 1.0)), cmd];
        let want = reference(&gpu, &list, (0.0, 0.0));
        let mut r = renderer(&gpu, false);
        let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
        let (n, most) = diff(&want, &got);
        let over = past(&want, &got, bar);
        println!("parity {name:<40} differ {n:>6} max {most} past the bar {over}");
        if over > edge {
            failed.push(format!("{name}: {n} pixels differ by up to {most}, {over} past {bar} (allowed {edge})"));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn gradient_bake_clipped_and_rotated_match_the_quads_within_1_lsb() {
    let gpu = gpu_or_skip!();
    let g = lin(Rect::new(20.0, 20.0, 300.0, 200.0), 135.0, opaque(), false, 0.0);
    let cases: Vec<(&str, Vec<DisplayCommand>)> = vec![
        ("rect clip", vec![DisplayCommand::PushClip(Rect::new(50.0, 40.0, 200.0, 120.0)), g.clone(), DisplayCommand::PopClip]),
        (
            "rounded clip",
            vec![
                DisplayCommand::PushClipRounded { rect: Rect::new(50.0, 40.0, 200.0, 120.0), radius: BorderRadius::uniform(30.0) },
                g.clone(),
                DisplayCommand::PopClip,
            ],
        ),
        (
            "rotation",
            vec![
                DisplayCommand::PushTransform { matrix: [0.966, 0.259, -0.259, 0.966, 40.0, -20.0], origin: (0.0, 0.0) },
                g.clone(),
                DisplayCommand::PopTransform,
            ],
        ),
    ];
    let clip = Rect::new(50.0, 40.0, 200.0, 120.0);
    let radius = rustkit_layout::BorderRadius::uniform(30.0);
    for (name, list) in cases {
        let want = reference(&gpu, &list, (0.0, 0.0));
        let mut r = renderer(&gpu, false);
        let got = draw(&gpu, &mut r, &list, (0.0, 0.0));
        let (n, most) = diff(&want, &got);
        let total = (W * H) as usize;
        assert!(ink(&got) > 1000, "{name}: drawn");
        // Past 1 LSB, where? The rounded clip's arc is antialiased for a textured quad (the
        // pixels it partly covers take its coverage, as an image's do); the per-cell quads left
        // those pixels out or in whole. Judged against Chrome, which antialiases the arc.
        let mut over_inside = 0;
        let mut over_arc = 0;
        for (i, (p, q)) in want.chunks_exact(4).zip(got.chunks_exact(4)).enumerate() {
            if p.iter().zip(q.iter()).all(|(x, y)| x.abs_diff(*y) <= 1) {
                continue;
            }
            let (x, y) = ((i as u32 % W) as f32 + 0.5, (i as u32 / W) as f32 + 0.5);
            let cov = rounded_rect_coverage(clip, radius, x, y);
            if name == "rounded clip" && cov > 0.0 && cov < 1.0 {
                over_arc += 1;
            } else {
                over_inside += 1;
            }
        }
        println!("clipped {name:<14} differ {n:>6} max {most} past 1 LSB: on the arc {over_arc} elsewhere {over_inside}");
        // Under a rotation the quads' cell edges and the texel edges are rasterised apart;
        // judged against Chrome, here only bounded.
        let bar = if name == "rotation" { total / 50 } else { 0 };
        assert!(over_inside <= bar, "{name}: {over_inside} pixels past 1 LSB off the clip's arc");
    }
}

